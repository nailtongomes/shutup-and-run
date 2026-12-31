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
pub(crate) mod tests {
    use super::*;
    use crate::config::Settings;
    use crate::viewonly::tests::{browser, KEY};
    use serde_json::Value;
    use std::collections::HashMap;
    use std::net::SocketAddr;
    use tokio::net::TcpListener;

    const TOKEN: &str = "desktop-test-token";
    pub(crate) const PASSWORD: &str = "sar-Vnc1";

    /// What the made-up VNC server says its screen is: 400x300, "made up".
    pub(crate) const INIT: &[u8] =
        b"\x01\x90\x01\x2c\x20\x18\0\x01\0\xff\0\xff\0\xff\x10\x08\0\0\0\0\0\0\0\x07made up";

    /// A VNC server: `version`, `kinds` of security, `PASSWORD` when it is
    /// asked, its screen, then every byte back as it came.
    pub(crate) async fn fake_vnc(version: &'static [u8; 12], kinds: &'static [u8]) -> u16 {
        fake_vnc_that(version, kinds, true, Default::default()).await
    }

    /// `fake_vnc`, with no `screen` as in a session of Remote Desktop, and
    /// the wrong passwords it was given, counted.
    async fn fake_vnc_that(
        version: &'static [u8; 12],
        kinds: &'static [u8],
        screen: bool,
        wrong: Arc<std::sync::atomic::AtomicU32>,
    ) -> u16 {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let port = listener.local_addr().unwrap().port();
        tokio::spawn(async move {
            while let Ok((mut vnc, _)) = listener.accept().await {
                let wrong = wrong.clone();
                tokio::spawn(async move {
                    vnc.write_all(version).await.ok()?;
                    let mut answer = [0u8; 12];
                    vnc.read_exact(&mut answer).await.ok()?;
                    assert_eq!(&answer, version);
                    vnc.write_all(&[&[kinds.len() as u8], kinds].concat())
                        .await
                        .ok()?;
                    let kind = vnc.read_u8().await.ok()?;
                    assert!(kinds.contains(&kind));
                    if kind == 2 {
                        let challenge: [u8; 16] = std::array::from_fn(|i| i as u8);
                        vnc.write_all(&challenge).await.ok()?;
                        let mut answer = [0u8; 16];
                        vnc.read_exact(&mut answer).await.ok()?;
                        // From openssl's DES, not from this file's.
                        let right = "ced50b89a00b03bc07ef1cc290645c7f";
                        let hex: String = answer.iter().map(|b| format!("{b:02x}")).collect();
                        if hex != right {
                            wrong.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                            vnc.write_u32(1).await.ok()?;
                            return None;
                        }
                    }
                    if kind == 2 || version[10] == b'8' {
                        vnc.write_u32(0).await.ok()?;
                    }
                    // Shared: nobody who has it open is put out.
                    assert_eq!(vnc.read_u8().await.ok()?, 1);
                    if screen {
                        vnc.write_all(INIT).await.ok()?;
                    }
                    let (mut from, mut to) = vnc.split();
                    tokio::io::copy(&mut from, &mut to).await.ok()
                });
            }
        });
        port
    }

    /// A Windows server's API, its VNC server at `port`: its URL.
    pub(crate) async fn windows_server(extra: &str, port: u16) -> String {
        serve(windows_launcher(extra, port)).await
    }

    fn windows_launcher(extra: &str, port: u16) -> Arc<Launcher> {
        static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
        let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("shutup-and-run-desktop-{}-{n}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut settings = Settings::from_toml_and_env(
            &format!(
                "token = \"{TOKEN}\"\nmax_slots = 1\nworker_os = \"windows\"\nresource_profile = \"server\"\n\
                 allowlist = [\"https://scripts.example.com/rpa/\"]\nhistory_path = '{}'\n{extra}",
                dir.join("jobs.sqlite").display()
            ),
            &HashMap::from([(crate::config::TEST_WINDOWS_EXE.to_string(), String::new())]),
        )
        .unwrap();
        settings.desktop_port = port;
        Launcher::new(settings, Arc::new(crate::mock::MockRuntime::new())).unwrap()
    }

    async fn serve(launcher: Arc<Launcher>) -> String {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}", listener.local_addr().unwrap());
        let app = crate::api::router(launcher);
        tokio::spawn(async move {
            axum::serve(
                listener,
                app.into_make_service_with_connect_info::<SocketAddr>(),
            )
            .await
        });
        url
    }

    pub(crate) fn token() -> &'static str {
        TOKEN
    }

    async fn asked(url: &str) -> (u16, Value) {
        let answer = reqwest::Client::builder()
            .no_proxy()
            .build()
            .unwrap()
            .get(format!("{url}/v1/desktop"))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap();
        (answer.status().as_u16(), answer.json().await.unwrap())
    }

    const ON: &str = "desktop_view = true\n";
    const WITH_PASSWORD: &str = "desktop_view = true\ndesktop_password = \"sar-Vnc1\"";

    #[test]
    fn a_short_password_is_padded_as_vnc_does() {
        let hex = |b: [u8; 16]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
        let challenge = std::array::from_fn(|i| i as u8);
        assert_eq!(
            hex(answer_to(challenge, "abc")),
            "9c22b4f2088c3465a1562c4b9d6edb04"
        );
    }

    #[tokio::test]
    async fn it_says_why_the_desktop_does_not_open() {
        let vnc = fake_vnc(b"RFB 003.008\n", &[2, 16]).await;
        let (status, answer) = asked(&windows_server(WITH_PASSWORD, vnc).await).await;
        assert_eq!((status, &answer["desktop"]), (200, &json!("ready")));
        // 3.7 has no result after "none".
        let open = fake_vnc(b"RFB 003.007\n", &[1]).await;
        assert_eq!(asked(&windows_server(ON, open).await).await.0, 200);

        let closed = {
            let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
            listener.local_addr().unwrap().port()
        };
        let old = fake_vnc(b"RFB 003.003\n", &[2]).await;
        let full = fake_vnc(b"RFB 003.008\n", &[]).await;
        let tls = fake_vnc(b"RFB 003.008\n", &[18]).await;
        for (extra, port, code) in [
            ("", vnc, VIEW_OFF),
            (ON, vnc, PASSWORD_REFUSED),
            (
                "desktop_view = true\ndesktop_password = \"wrong\"",
                vnc,
                PASSWORD_REFUSED,
            ),
            (ON, closed, NOT_AVAILABLE),
            (ON, old, NOT_AVAILABLE),
            (ON, full, NOT_AVAILABLE),
            (WITH_PASSWORD, tls, NOT_AVAILABLE),
        ] {
            let (status, answer) = asked(&windows_server(extra, port).await).await;
            assert_eq!((status, &answer["code"]), (404, &json!(code)), "{extra}");
            let text = answer.to_string();
            assert!(
                !text.contains(PASSWORD) && !text.contains("wrong"),
                "{text}"
            );
        }
    }

    #[test]
    fn only_a_windows_server_takes_the_keys_and_a_password_vnc_can_hold() {
        let load = |extra: &str, windows: bool| {
            let mut env = HashMap::new();
            let mut text = "token = \"desktop-test-token\"\nmax_slots = 1\nhistory_path = '/tmp/x.sqlite'\nresource_profile = \"server\"\n".to_string();
            if windows {
                env.insert(crate::config::TEST_WINDOWS_EXE.to_string(), String::new());
                text +=
                    "worker_os = \"windows\"\nallowlist = [\"https://scripts.example.com/rpa/\"]\n";
            } else {
                text += "allowlist = [\"alpine\"]\n";
            }
            Settings::from_toml_and_env(&(text + extra), &env)
        };
        let off = load("", true).unwrap();
        assert!(!off.desktop_view && off.desktop_port == PORT);
        assert!(load(ON, true).unwrap().desktop_view);
        for (extra, windows, why) in [
            (ON, false, "for a Windows server"),
            ("desktop_password = \"x\"", false, "for a Windows server"),
            ("desktop_password = \"nine-long\"", true, "at most 8"),
            ("desktop_password = \"a b\"", true, "at most 8"),
        ] {
            let err = load(extra, windows).unwrap_err();
            assert!(
                err.0.contains(why) && !err.0.contains("nine-long"),
                "{err:?}"
            );
        }
        assert!(crate::config::find_key("desktop_password").unwrap().secret);
    }

    async fn upgrade(url: &str, auth: &str) -> (String, TcpStream) {
        let host = url.strip_prefix("http://").unwrap();
        let mut socket = TcpStream::connect(host).await.unwrap();
        // The key and its answer are RFC 6455's own.
        let request = format!(
            "GET /v1/desktop/websockify HTTP/1.1\r\nHost: {host}\r\n{auth}Upgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
        );
        socket.write_all(request.as_bytes()).await.unwrap();
        let mut head = Vec::new();
        while !head.ends_with(b"\r\n\r\n") {
            head.push(socket.read_u8().await.unwrap());
        }
        (String::from_utf8(head).unwrap(), socket)
    }

    async fn frame_of(socket: &mut TcpStream) -> (u8, Vec<u8>) {
        tokio::time::timeout(Duration::from_secs(5), async {
            let opcode = socket.read_u8().await.unwrap();
            let len = match socket.read_u8().await.unwrap() {
                126 => usize::from(socket.read_u16().await.unwrap()),
                127 => socket.read_u64().await.unwrap() as usize,
                n => usize::from(n),
            };
            let mut payload = vec![0; len];
            socket.read_exact(&mut payload).await.unwrap();
            (opcode, payload)
        })
        .await
        .unwrap()
    }

    #[tokio::test]
    async fn the_browser_gets_the_desktop_with_no_password_behind_the_token() {
        let vnc = fake_vnc(b"RFB 003.008\n", &[2]).await;
        let url = windows_server(WITH_PASSWORD, vnc).await;
        let (head, _) = upgrade(&url, "").await;
        assert!(head.starts_with("HTTP/1.1 401"), "{head}");
        let off = windows_server("", vnc).await;
        let auth = format!("Authorization: Bearer {TOKEN}\r\n");
        let (head, _) = upgrade(&off, &auth).await;
        assert!(head.starts_with("HTTP/1.1 404"), "{head}");

        let (head, mut socket) = upgrade(&url, &auth).await;
        assert!(
            head.starts_with("HTTP/1.1 101")
                && head
                    .to_lowercase()
                    .contains("sec-websocket-accept: s3pplmbitxaq9kygzzhzrbk+xoo="),
            "{head}"
        );
        let hello = b"RFB 003.008\n".to_vec();
        assert_eq!(frame_of(&mut socket).await, (0x82, hello.clone()));
        socket.write_all(&browser(0x2, &hello)).await.unwrap();
        assert_eq!(frame_of(&mut socket).await, (0x82, vec![1, 1]));
        // The choice, `ClientInit` and what follows, in one write and split
        // anywhere; a pong between them is no payload.
        let mut wire = browser(0x2, &[1, 1]);
        wire.extend(browser(0xA, b""));
        wire.extend(browser(0x2, &KEY[..3]));
        wire.extend(browser(0x0, &KEY[3..]));
        for piece in wire.chunks(5) {
            socket.write_all(piece).await.unwrap();
        }
        assert_eq!(frame_of(&mut socket).await, (0x82, vec![0; 4]));
        assert_eq!(frame_of(&mut socket).await, (0x82, INIT.to_vec()));
        let mut echoed = Vec::new();
        while echoed.len() < KEY.len() {
            echoed.extend(frame_of(&mut socket).await.1);
        }
        assert_eq!(echoed, KEY);
        // A picture, larger than any one read.
        let picture: Vec<u8> = (0..200_000u32).map(|n| (n % 251) as u8).collect();
        for chunk in picture.chunks(60_000) {
            socket.write_all(&browser(0x2, chunk)).await.unwrap();
        }
        let mut echoed = Vec::new();
        while echoed.len() < picture.len() {
            echoed.extend(frame_of(&mut socket).await.1);
        }
        assert!(echoed == picture);
        // The browser closes: so does this end.
        socket.write_all(&browser(0x8, b"")).await.unwrap();
        assert_eq!(frame_of(&mut socket).await.0, 0x88);

        // In control too, a frame of more than 1 MiB ends it, at its header.
        let (_, mut socket) = upgrade(&url, &auth).await;
        let greeting = [&hello[..], &[1, 1]].concat();
        socket.write_all(&browser(0x2, &greeting)).await.unwrap();
        for _ in 0..4 {
            assert_eq!(frame_of(&mut socket).await.0, 0x82);
        }
        let mut wire = vec![0x82, 0x80 | 127];
        wire.extend((4u64 << 20).to_be_bytes());
        socket.write_all(&wire).await.unwrap();
        assert_eq!(frame_of(&mut socket).await.0, 0x88);
    }

    /// `desktop_state` of `/health`, once there is one.
    async fn health(url: &str) -> Value {
        let http = reqwest::Client::builder().no_proxy().build().unwrap();
        for _ in 0..200 {
            let answer: Value = http
                .get(format!("{url}/health"))
                .bearer_auth(TOKEN)
                .send()
                .await
                .unwrap()
                .json()
                .await
                .unwrap();
            assert_eq!(answer["desktop"], true);
            if !answer["desktop_state"].is_null() {
                return answer["desktop_state"].clone();
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("/health never said how the desktop is");
    }

    /// 0.3.13 (#146): a password taken is not a screen.
    #[tokio::test]
    async fn a_vnc_server_with_no_screen_is_not_ready() {
        let vnc = fake_vnc_that(b"RFB 003.008\n", &[2], false, Default::default()).await;
        let url = windows_server(WITH_PASSWORD, vnc).await;
        let (status, answer) = asked(&url).await;
        assert_eq!((status, &answer["code"]), (404, &json!(NO_SESSION)));
        assert_eq!(health(&url).await, NO_SESSION);
        let auth = format!("Authorization: Bearer {TOKEN}\r\n");
        let (head, _) = upgrade(&url, &auth).await;
        assert!(head.starts_with("HTTP/1.1 404"), "{head}");
    }

    /// #151: a session that ended is seen within a minute or so, and not by
    /// asking at every reading.
    #[tokio::test]
    async fn a_screen_that_went_away_is_soon_not_ready() {
        let vnc = fake_vnc_that(b"RFB 003.008\n", &[2], false, Default::default()).await;
        let launcher = windows_launcher(WITH_PASSWORD, vnc);
        let ready = |ago: u64| {
            let at = Instant::now().checked_sub(Duration::from_secs(ago));
            launcher.desktop.0.lock().unwrap().last = Some((Ok(()), at.unwrap()));
        };
        ready(30);
        assert_eq!(Health::state(&launcher), Some("ready"));
        assert!(!launcher.desktop.0.lock().unwrap().asking);
        ready(61);
        assert_eq!(Health::state(&launcher), Some("ready"));
        for _ in 0..100 {
            if Health::state(&launcher) != Some("ready") {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(Health::state(&launcher), Some(NO_SESSION));
    }

    /// #151: a message of many frames, more than 1 MiB together, is a stream
    /// that goes through; what is held is never more than a frame and a read.
    #[tokio::test]
    async fn a_message_of_many_frames_is_never_gathered() {
        const FRAME: usize = 700 * 1024;
        let (mut from_browser, from) = tokio::io::duplex(64 * 1024);
        tokio::spawn(async move {
            for opcode in [0x2, 0x0, 0x0, 0x0] {
                // Not the last of its message, and masked with zeros.
                let mut wire = vec![opcode, 0x80 | 127];
                wire.extend((FRAME as u64).to_be_bytes());
                wire.extend([0; 4]);
                wire.extend(vec![7; FRAME]);
                from_browser.write_all(&wire).await.unwrap();
            }
        });
        let mut input = Input {
            from,
            frames: Vec::new(),
            bytes: Vec::new(),
        };
        let mut passed = 0;
        while input.more().await.is_some() {
            let held = input.bytes.len() + input.frames.len();
            assert!(held <= FRAME + 8 * 1024, "{held}");
            passed += std::mem::take(&mut input.bytes).len();
        }
        assert_eq!(passed, 4 * FRAME);
    }

    /// TightVNC locks 127.0.0.1 out for up to an hour after wrong passwords.
    #[tokio::test]
    async fn health_never_tries_a_refused_password_again() {
        let wrong = Arc::new(std::sync::atomic::AtomicU32::new(0));
        let vnc = fake_vnc_that(b"RFB 003.008\n", &[2], true, wrong.clone()).await;
        let url = windows_server("desktop_view = true\ndesktop_password = \"wrong\"", vnc).await;
        assert_eq!(health(&url).await, PASSWORD_REFUSED);
        for _ in 0..3 {
            assert_eq!(health(&url).await, PASSWORD_REFUSED);
            assert_eq!(asked(&url).await.1["code"], PASSWORD_REFUSED);
        }
        assert_eq!(wrong.load(std::sync::atomic::Ordering::SeqCst), 1);
        let vnc = fake_vnc(b"RFB 003.008\n", &[2]).await;
        assert_eq!(
            health(&windows_server(WITH_PASSWORD, vnc).await).await,
            "ready"
        );
    }

    /// Not a test: a panel and a Windows server's API over a real VNC server
    /// of this machine, for a hand run in a browser (docs/TESTING.md).
    /// `SAR_VNC_PORT=5901 SAR_VNC_PASSWORD=... cargo test -- --ignored a_real_vnc`
    #[tokio::test]
    #[ignore]
    async fn a_real_vnc_server_behind_the_api() {
        let port = std::env::var("SAR_VNC_PORT").unwrap().parse().unwrap();
        let password = std::env::var("SAR_VNC_PASSWORD").unwrap();
        let url = windows_server(
            &format!("desktop_view = true\ndesktop_password = \"{password}\""),
            port,
        )
        .await;
        println!("URL {url} TOKEN {TOKEN}");
        println!("{:?}", asked(&url).await);
        tokio::time::sleep(Duration::from_secs(600)).await;
    }
}
