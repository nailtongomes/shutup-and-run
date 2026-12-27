//! A server reached through the operator's relay (0.2.50): no public
//! address, no domain, no port forwarded and no reverse proxy of its own.
//!
//! With `reach` in its config (`sars://ID:SECRET@HOST:PORT?token=TOKEN`, the
//! line the monitor makes), the worker keeps `IDLE` connections open to the
//! relay, as a PC of internet sharing does (`src/internet.rs`), and says it
//! is a server (`relay::Hello::server`). The relay answers
//! `https://HOST:PORT/s/ID/...` by taking one of them, saying who asks
//! (`H address`), and sending the request on it; here it is served by the
//! same API as the worker's own port, with its token, its bans (by that
//! address) and its limits, and nothing else: never the local page, which
//! answers loopback only. One request per connection, or one upgrade (a
//! job's screen); a new connection takes the place of each one taken.
//!
//! The token is the relay's token of this server (`relay::server_token`,
//! 0.3.1; the servers' token of earlier lines still joins), not the PCs': a
//! client's PC cannot stand in for a server, and a server's line joins as
//! its own id only. The relay sees the
//! requests (it holds the certificate); it is the operator's.

use crate::internet::{read_line, read_until_capped, take_line, HELLO, REPLY_TIMEOUT};
use std::net::{IpAddr, Ipv4Addr, SocketAddr};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::{Arc, Mutex, OnceLock};
use std::time::Duration;
use tokio::io::{AsyncWriteExt, BufReader};
use tokio::sync::mpsc;

/// Connections kept open, waiting for a request. Each request takes one, and
/// the worker dials the next at once; a burst of the monitor waits for them
/// a round trip, up to the relay's own wait.
pub const IDLE: usize = 8;
const PING: Duration = Duration::from_secs(10);
/// No word from the relay for this long: the connection is dead.
const SILENT: Duration = Duration::from_secs(30);
const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(30);

pub const NOT_CONNECTED: &str = "REACH_NOT_CONNECTED";
pub const REFUSED: &str = "REACH_REFUSED";

/// The `reach` of the config: where the relay is and who this server is
/// there. Its secret and token are printed nowhere.
#[derive(Clone, PartialEq, Eq)]
pub struct Reach {
    pub relay: String,
    pub tls: bool,
    pub pin: Option<String>,
    pub id: String,
    secret: String,
    token: String,
}

impl std::fmt::Debug for Reach {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.debug_struct("Reach")
            .field("relay", &self.relay)
            .field("tls", &self.tls)
            .field("pin", &self.pin)
            .field("id", &self.id)
            .finish_non_exhaustive()
    }
}

impl Reach {
    /// The address the monitor and an orchestrator use for this server.
    pub fn url(&self) -> String {
        let scheme = if self.tls { "https" } else { "http" };
        format!("{scheme}://{}/s/{}", self.relay, self.id)
    }
}

/// `sars://ID:SECRET@HOST:PORT?token=TOKEN[&pin=SHA256]`, or `sar://` for a
/// relay `--plain`, said by name. An error never repeats the value.
pub fn parse(text: &str) -> Result<Reach, String> {
    let bad = "reach: not a server's line; it looks like sars://ID:SECRET@HOST:PORT?token=TOKEN, as the monitor gave it";
    let found = crate::internet::parse_join(text).map_err(|_| bad.to_string())?;
    let (id, secret) = found.login.ok_or(bad)?;
    let token = found.token.ok_or(bad)?;
    Ok(Reach {
        relay: found.relay,
        tls: found.tls,
        pin: found.pin,
        id,
        secret,
        token,
    })
}

/// How the connections to the relay are, for `status.json` and the doctor.
#[derive(Default)]
struct State {
    relay: String,
    url: String,
    idle: AtomicUsize,
    refused: Mutex<Option<String>>,
    error: Mutex<Option<String>>,
}

static STATE: OnceLock<Arc<State>> = OnceLock::new();

/// `connected` (a connection waits for a request), `refused` (the relay
/// said no: the line is wrong or the id is another's) or `connecting`.
fn state_word(state: &State) -> &'static str {
    if state.idle.load(Ordering::Relaxed) > 0 {
        "connected"
    } else if state.refused.lock().unwrap().is_some() {
        "refused"
    } else {
        "connecting"
    }
}

/// `reach` of `status.json`: null when this machine is not reached through
/// a relay. Never the secret or the token.
pub fn view() -> serde_json::Value {
    let Some(state) = STATE.get() else {
        return serde_json::Value::Null;
    };
    let error = state
        .refused
        .lock()
        .unwrap()
        .clone()
        .or_else(|| state.error.lock().unwrap().clone());
    serde_json::json!({
        "relay": state.relay,
        "url": state.url,
        "state": state_word(state),
        "idle": state.idle.load(Ordering::Relaxed),
        "error": (state_word(state) != "connected").then_some(error).flatten(),
    })
}

/// What changes `view` in a way worth a new `status.json`.
pub fn signature() -> String {
    STATE
        .get()
        .map(|state| format!("|reach:{}", state_word(state)))
        .unwrap_or_default()
}

/// Counts down when dropped.
struct Count<'a>(&'a AtomicUsize);

impl<'a> Count<'a> {
    fn up(counter: &'a AtomicUsize) -> Self {
        counter.fetch_add(1, Ordering::Relaxed);
        Count(counter)
    }
}

impl Drop for Count<'_> {
    fn drop(&mut self) {
        self.0.fetch_sub(1, Ordering::Relaxed);
    }
}

type Link = BufReader<crate::tls::Stream>;

/// The connections the relay handed a request on, as a listener for
/// `axum::serve`: its address is the one the relay saw.
struct Tunnels(mpsc::Receiver<(Link, SocketAddr)>);

impl axum::serve::Listener for Tunnels {
    type Io = Link;
    type Addr = SocketAddr;

    async fn accept(&mut self) -> (Self::Io, Self::Addr) {
        match self.0.recv().await {
            Some(taken) => taken,
            None => std::future::pending().await,
        }
    }

    fn local_addr(&self) -> std::io::Result<Self::Addr> {
        Ok(SocketAddr::from((Ipv4Addr::UNSPECIFIED, 0)))
    }
}

/// The address a request is served as: the one the relay saw, but never
/// this machine's own loopback, whose bans and pages are the local ones'.
fn served_as(from: IpAddr) -> SocketAddr {
    let from = if from.is_loopback() || from.is_unspecified() {
        IpAddr::V4(Ipv4Addr::UNSPECIFIED)
    } else {
        from
    };
    SocketAddr::new(from, 0)
}

/// When the config has `reach`: dials the relay and serves the worker's
/// API, without the local page, on what it hands over, for as long as the
/// process runs.
pub fn start(launcher: &Arc<crate::launcher::Launcher>) {
    if let Some(reach) = launcher.settings().reach.clone() {
        spawn(reach, crate::api::api_router(launcher.clone()));
    }
}

pub(crate) fn spawn(reach: Reach, api: axum::Router) {
    let state = STATE
        .get_or_init(|| {
            Arc::new(State {
                relay: reach.relay.clone(),
                url: reach.url(),
                ..Default::default()
            })
        })
        .clone();
    let (taken, tunnels) = mpsc::channel(IDLE * 4);
    tokio::spawn(async move {
        let listener = axum::serve::ListenerExt::tap_io(Tunnels(tunnels), |_| {});
        let app = api.into_make_service_with_connect_info::<SocketAddr>();
        if let Err(err) = axum::serve(listener, app).await {
            tracing::warn!(error = %err, "serving through the relay stopped");
        }
    });
    tracing::info!(relay = %reach.relay, id = %reach.id, url = %reach.url(), "reached through the relay");
    for _ in 0..IDLE {
        let (reach, state, taken) = (reach.clone(), state.clone(), taken.clone());
        crate::alive::keep("a connection to the relay", move || {
            slot(reach.clone(), state.clone(), taken.clone())
        });
    }
}

async fn slot(reach: Reach, state: Arc<State>, taken: mpsc::Sender<(Link, SocketAddr)>) {
    let mut backoff = BACKOFF_MIN;
    loop {
        let began = tokio::time::Instant::now();
        match link(&reach, &state, &taken).await {
            Ok(()) => backoff = BACKOFF_MIN,
            Err(err) => {
                *state.error.lock().unwrap() = Some(err);
                if began.elapsed() > BACKOFF_MAX {
                    backoff = BACKOFF_MIN;
                }
                // Apart in time, so the connections do not knock together.
                let roll = crate::launcher::random_id();
                let jitter =
                    Duration::from_millis(u64::from_str_radix(&roll[..3], 16).unwrap_or(0) % 1000);
                tokio::time::sleep(backoff + jitter).await;
                backoff = (backoff * 2).min(BACKOFF_MAX);
            }
        }
    }
}

/// The greeting of a server: the servers' token, and `k=server`.
fn greeting(reach: &Reach) -> String {
    let about = crate::relay::Hello {
        version: Some(env!("CARGO_PKG_VERSION").to_string()),
        wait: None,
        server: true,
    };
    format!(
        "{HELLO} {} {} {} {}\n",
        reach.id,
        reach.secret,
        reach.token,
        about.word()
    )
}

/// One connection, from the dial until a request comes on it (handed to
/// the API) or it dies.
async fn link(
    reach: &Reach,
    state: &State,
    taken: &mpsc::Sender<(Link, SocketAddr)>,
) -> Result<(), String> {
    let stream = crate::internet::dial_relay(&reach.relay, reach.tls, reach.pin.as_deref()).await?;
    let mut s = BufReader::new(stream);
    s.write_all(greeting(reach).as_bytes())
        .await
        .map_err(|e| format!("the relay {}: {e}", reach.relay))?;
    let reply = tokio::time::timeout(REPLY_TIMEOUT, read_line(&mut s))
        .await
        .map_err(|_| format!("the relay {} did not greet back", reach.relay))??;
    if let Some(reason) = reply.strip_prefix("NO") {
        let reason = reason.trim().to_string();
        if reason == "not a shutup-and-run PC" {
            return Err(format!(
                "the relay {} is older than 0.2.50: it reaches no server",
                reach.relay
            ));
        }
        if state.refused.lock().unwrap().as_deref() != Some(reason.as_str()) {
            tracing::warn!(relay = %reach.relay, %reason, "the relay refused this server");
        }
        *state.refused.lock().unwrap() = Some(reason.clone());
        return Err(format!("the relay refused this server: {reason}"));
    }
    if !reply.starts_with("OK") {
        return Err(format!("the relay answered {reply:?}"));
    }
    if state.refused.lock().unwrap().take().is_some() || state.idle.load(Ordering::Relaxed) == 0 {
        tracing::info!(relay = %reach.relay, url = %reach.url(), "connected to the relay");
    }
    *state.error.lock().unwrap() = None;
    let idle = Count::up(&state.idle);
    let mut buf = Vec::new();
    let mut heard = tokio::time::Instant::now();
    loop {
        match tokio::time::timeout(PING, read_until_capped(&mut s, &mut buf)).await {
            Err(_) => {
                if heard.elapsed() >= SILENT {
                    return Err("the relay stopped answering".to_string());
                }
                s.write_all(b"P\n")
                    .await
                    .map_err(|e| format!("the relay: {e}"))?;
            }
            Ok(Err(e)) => return Err(e),
            Ok(Ok(false)) => return Err("the relay closed the connection".to_string()),
            Ok(Ok(true)) => {
                heard = tokio::time::Instant::now();
                let line = take_line(&mut buf);
                if line == "P" {
                    continue;
                }
                let Some(from) = line
                    .strip_prefix("H ")
                    .and_then(|ip| ip.trim().parse::<IpAddr>().ok())
                else {
                    // A relay of before 0.2.50 asks a stream of a PC.
                    let _ = s.write_all(b"NO this is a server, not a PC\n").await;
                    return Err(format!("the relay sent {line:?}"));
                };
                drop(idle);
                s.write_all(b"A\n")
                    .await
                    .map_err(|e| format!("the relay: {e}"))?;
                let _ = taken.send((s, served_as(from))).await;
                return Ok(());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_servers_line_is_read_and_never_printed() {
        let reach =
            parse("sars://vm-3:0123456789abcdef0123456789abcdef@relay.example.com:7000?token=abcdef0123456789")
                .unwrap();
        assert_eq!(reach.relay, "relay.example.com:7000");
        assert_eq!(reach.id, "vm-3");
        assert!(reach.tls);
        assert_eq!(reach.url(), "https://relay.example.com:7000/s/vm-3");
        let shown = format!("{reach:?}");
        assert!(!shown.contains("0123456789abcdef0123") && !shown.contains("abcdef0123456789"));
        for wrong in [
            "",
            "https://relay.example.com:7000",
            "sars://relay.example.com:7000?token=abcdef0123456789",
            "sars://vm-3:0123456789abcdef0123456789abcdef@relay.example.com:7000",
            "sars://vm-3:short@relay.example.com:7000?token=abcdef0123456789",
        ] {
            let err = parse(wrong).unwrap_err();
            assert!(!err.contains("0123456789abcdef0123"), "{err}");
        }
    }

    #[test]
    fn the_greeting_says_server_with_the_servers_token() {
        let reach = parse(
            "sar://vm-3:0123456789abcdef0123456789abcdef@10.0.0.2:7000?token=abcdef0123456789",
        )
        .unwrap();
        let hello = greeting(&reach);
        assert!(hello.starts_with("SAR2 vm-3 0123456789abcdef0123456789abcdef abcdef0123456789 v="));
        assert!(hello.trim_end().ends_with(",k=server"), "{hello}");
    }

    #[test]
    fn a_request_is_never_served_as_this_machines_loopback() {
        assert_eq!(
            served_as("127.0.0.1".parse().unwrap()).ip().to_string(),
            "0.0.0.0"
        );
        assert_eq!(
            served_as("::1".parse().unwrap()).ip().to_string(),
            "0.0.0.0"
        );
        assert_eq!(
            served_as("203.0.113.9".parse().unwrap()).ip().to_string(),
            "203.0.113.9"
        );
    }
}
