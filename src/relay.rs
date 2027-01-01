//! The operator's side of internet sharing (`src/internet.rs`): a PC dials
//! in and leaves idle connections here; a container asks this HTTP proxy for
//! `host:port` and gets one of them, so its traffic leaves from the PC.
//!
//! `shutup-and-run relay` runs on a server the PCs can reach, usually in a
//! container beside the operator's own (examples/relay). Two ports:
//!
//! - agents (7000): where PCs dial in. Any PC may; an id already connected
//!   with another password is refused.
//! - proxy (8080, on loopback unless told otherwise): HTTP proxy, `CONNECT`
//!   and plain `http://` requests. The PC is chosen by the proxy login:
//!   user = the PC's id, password = its secret. Chrome takes no login on the
//!   command line, so `--open PORT=ID:SECRET` adds a port with no login that
//!   always goes out through that PC. Keep both on a network only the
//!   operator's containers reach. `GET /status` with a PC's login is that
//!   PC; `GET /pcs` with the relay's token as a bearer is every PC, on this
//!   port and on the agents' port, where the owner's monitor reaches it.
//!
//! A login may name several PCs in order, `vm1+vm2+phone`, when they share
//! one password: each new stream goes out through the first of them that is
//! connected and has a free place (`Relay::choose`). A stream already open
//! stays on its PC and ends with it.
//!
//! It keeps nothing on disk. Alpha: plain TCP, see docs/INTERNET.md.

mod command;
mod pcs;
mod proxy;
mod servers;

use crate::internet::{
    read_line, read_until_capped, splice, take_line, valid_target, valid_word, HELLO,
    REPLY_TIMEOUT, STREAM_IDLE,
};
use base64::Engine;
use std::collections::HashMap;
use std::net::{IpAddr, SocketAddr};
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncReadExt, AsyncWriteExt, BufReader};
use tokio::net::{TcpListener, TcpStream};
use tokio::sync::{oneshot, Notify, OwnedSemaphorePermit, Semaphore};

pub use command::*;
pub(crate) use pcs::*;
pub(crate) use proxy::*;
use servers::*;

/// How long a container's request waits for a PC's idle connection.
const CLAIM_WAIT: Duration = Duration::from_secs(10);
/// An idle connection that says nothing for this long is gone. PCs ping
/// every 10 s.
const SILENT_MAX: Duration = Duration::from_secs(35);
/// An idle connection heard from this recently is tried first, and a PC
/// heard from this recently is connected. PCs ping every 10 s.
const FRESH_MS: u64 = 15_000;
/// After a claim took one of a PC's idle connections, the PC is still
/// connected for this long while it has none: it dials the next at once,
/// in about one round trip. In a burst, its streams wait for it instead of
/// going out through the next PC of a login (`Relay::choose`).
const REFILL_MS: u64 = 3_000;
/// A PC says `A` at once when a connection is claimed. Without it the
/// connection is dead (the PC slept, its Wi-Fi changed) and another is tried.
const ACK_TIMEOUT: Duration = Duration::from_secs(3);
const ATTEMPTS: usize = 3;
/// The PC's answer once it dialed the site: DNS, then 3 s per address.
const DIAL_REPLY: Duration = Duration::from_secs(30);
/// After a PC's last connection is gone, its id keeps its password this
/// long: a PC that slept a while gets its id back, not someone else.
const RESERVE: Duration = Duration::from_secs(10 * 60);
/// Idle connections one PC may leave here: twice what a PC keeps
/// (`internet::IDLE_CONNECTIONS`), for the dead ones not yet noticed.
const IDLE_MAX: usize = 128;
/// Streams one PC carries at once: 7 consumers (the owner's number) of
/// about 20 each, which is what one Chromium held at most while loading
/// pages (`tests/internet/load.mjs`). A client's home or phone upload is
/// shared by all of them, and one consumer out of control must not take
/// it all. One more waits for one to end, up to `CLAIM_WAIT`, then `503`.
pub(crate) const PC_STREAMS: usize = 7 * 20;
/// PCs one login may name, `vm1+vm2+phone`.
pub(crate) const GROUP_MAX: usize = 16;
/// How often a login of several PCs looks again for one that is free.
const GROUP_RETRY: Duration = Duration::from_millis(200);

/// Who may use the proxy, besides private networks (loopback, 10/8,
/// 172.16/12, 192.168/16, 100.64/10, fc00::/7 and the like: the operator's
/// containers, Docker's bridges, a VPN): one address or one network of
/// `--proxy-from`, `203.0.113.7` or `203.0.113.0/28`. Every other address
/// is answered `403`, so a proxy published on the internet by mistake, or
/// on purpose for a datacenter of the operator's, is not open to anyone
/// who finds it.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub(crate) struct Net {
    addr: IpAddr,
    bits: u8,
}

impl Net {
    fn parse(text: &str) -> Result<Net, String> {
        let (addr, bits) = match text.split_once('/') {
            Some((addr, bits)) => (addr, Some(bits)),
            None => (text, None),
        };
        let addr: IpAddr = addr
            .parse()
            .map_err(|_| format!("{text}: not an address or a network"))?;
        let addr = addr.to_canonical();
        let max = if addr.is_ipv4() { 32 } else { 128 };
        let bits = match bits {
            None => max,
            Some(bits) => bits
                .parse::<u8>()
                .ok()
                .filter(|b| *b <= max)
                .ok_or_else(|| format!("{text}: the network's size is 0 to {max}"))?,
        };
        Ok(Net { addr, bits })
    }

    fn contains(&self, ip: IpAddr) -> bool {
        let wide = |ip: IpAddr| match ip {
            IpAddr::V4(v4) => u128::from(u32::from(v4)),
            IpAddr::V6(v6) => u128::from(v6),
        };
        let ip = ip.to_canonical();
        if ip.is_ipv4() != self.addr.is_ipv4() {
            return false;
        }
        let width = if ip.is_ipv4() { 32 } else { 128 };
        let shift = width - u32::from(self.bits);
        shift >= 128 || (wide(ip) >> shift) == (wide(self.addr) >> shift)
    }
}

/// `--proxy-from`: addresses and networks separated by commas or spaces,
/// or `any` for every address (a container anywhere, the password alone
/// guards the proxy).
pub(crate) fn parse_proxy_from(text: &str) -> Result<Vec<Net>, String> {
    text.split([',', ' '])
        .filter(|s| !s.is_empty())
        .map(|word| match word {
            "any" => Ok(vec![Net::parse("0.0.0.0/0")?, Net::parse("::/0")?]),
            word => Net::parse(word).map(|net| vec![net]),
        })
        .collect::<Result<Vec<_>, _>>()
        .map(|nets| nets.concat())
}

/// Ports a container's stream usually goes to. A stream to another is
/// counted for the operator (`Stats::ports`, a flag in `GET /pcs`), never
/// refused: mail (25, 465, 587) through a client's home is the abuse to
/// look for.
const USUAL_PORTS: [u16; 2] = [80, 443];
const MAIL_PORTS: [u16; 4] = [25, 465, 587, 2525];
/// Distinct addresses (containers) that used one PC within the last hour
/// above which `GET /pcs` flags it: its password may be in other hands.
const MANY_USERS: usize = 20;
/// Wrong proxy logins from one address within the last hour from which
/// `GET /pcs` lists it.
const WRONG_LOGINS: u64 = 20;
const HOUR_MS: u64 = 3_600_000;
/// Entries kept per map of the flags, so a flood cannot grow them.
const FLAG_ENTRIES: usize = 1024;

/// The PCs a login names, in order: `vm1+vm2+phone`, or one id. `None`
/// for a name no PC could have, or the same PC twice.
pub(crate) fn members(login: &str) -> Option<Vec<&str>> {
    let names: Vec<&str> = login.split('+').collect();
    let ok = (1..=GROUP_MAX).contains(&names.len())
        && names.iter().all(|name| valid_word(name, 1..=64))
        && names
            .iter()
            .enumerate()
            .all(|(i, name)| !names[..i].contains(name));
    ok.then_some(names)
}
const HEAD_MAX: usize = 16 * 1024;
const SUMMARY_EVERY: Duration = Duration::from_secs(60);
/// After a failed `accept` (no file descriptor left), before the next: a
/// loop that does not wait burns a core until one frees.
const ACCEPT_PAUSE: Duration = Duration::from_millis(100);

type Link = BufReader<crate::tls::Stream>;
type Claim = oneshot::Sender<oneshot::Sender<Link>>;

/// What a PC of 0.2.43 or later says of itself, in the last word of its
/// greeting (`v=0.2.43`, `v=0.2.43,w=INTERNET_PAUSED,r=3600`): its version,
/// and, on the one connection it keeps while it waits, the code of the wait
/// and the seconds until it ends, when known. The word has an `=`, which
/// no token has, so it is never read as one. A relay older than 0.2.43
/// refuses a greeting of five words; the PC then greets it without the
/// word (`internet::link`).
#[derive(Debug, Default, Clone, PartialEq, Eq)]
pub(crate) struct Hello {
    pub(crate) version: Option<String>,
    pub(crate) wait: Option<(String, Option<u64>)>,
    /// A worker that dials in to be reached (`k=server`, 0.2.50): its
    /// connections carry requests to its API, never a container's stream.
    pub(crate) server: bool,
}

impl Hello {
    pub(crate) fn word(&self) -> String {
        let mut word = format!("v={}", self.version.as_deref().unwrap_or("0"));
        if let Some((code, resumes)) = &self.wait {
            word.push_str(&format!(",w={code}"));
            if let Some(secs) = resumes {
                word.push_str(&format!(",r={secs}"));
            }
        }
        if self.server {
            word.push_str(",k=server");
        }
        word
    }

    fn parse(word: &str) -> Option<Hello> {
        let mut hello = Hello::default();
        let mut code = None;
        let mut resumes = None;
        for part in word.split(',') {
            match part.split_once('=')? {
                ("v", v) if valid_word(v, 1..=32) => hello.version = Some(v.to_string()),
                ("w", w) if valid_word(w, 1..=64) => code = Some(w.to_string()),
                ("r", r) => resumes = Some(r.parse::<u64>().ok()?),
                ("k", "server") => hello.server = true,
                // A later release may say more: not a reason to refuse it.
                _ => {}
            }
        }
        hello.wait = code.map(|code| (code, resumes));
        Some(hello)
    }
}

/// The one connection a PC keeps while it waits (paused, on battery, ...):
/// never claimed, it only says why, until the PC resumes or goes.
struct Waiting {
    code: String,
    /// When the wait ends, in milliseconds since the relay started.
    resumes_at: Option<u64>,
    heard: Arc<AtomicU64>,
    /// Never used: holds the connection's claim open, so it is not closed.
    _claim: Claim,
}

/// An idle connection: the way to claim it, and when its PC last pinged.
struct Idle {
    claim: Claim,
    heard: Arc<AtomicU64>,
}

/// What a PC carries now, when any of its connections was last alive, in
/// milliseconds since the relay started, and the bytes of the streams it
/// carried since then: sent by the containers, received by them, how
/// many streams it refused for carrying `PC_STREAMS` already, and when the
/// last of those was (milliseconds since the relay started, 0 for none).
#[derive(Default)]
pub(crate) struct Stats {
    open: AtomicUsize,
    seen: AtomicU64,
    sent: AtomicU64,
    received: AtomicU64,
    busy: AtomicU64,
    busy_at: AtomicU64,
    /// Streams open now by each address that asked for them: the
    /// operator's containers sharing this PC.
    users: Mutex<HashMap<IpAddr, usize>>,
    /// Each address that opened a stream, and when last (milliseconds
    /// since the relay started), for the last hour.
    users_hour: Mutex<HashMap<IpAddr, u64>>,
    /// Streams to a port outside `USUAL_PORTS`, by port.
    ports: Mutex<HashMap<u16, u64>>,
}

impl Stats {
    /// A stream from `ip` to `port`: kept for the flags. The log lines to
    /// print, the first time this PC goes to a port, and when it crosses
    /// `MANY_USERS`.
    fn note(&self, id: &str, ip: IpAddr, port: u16, now: u64) -> Vec<String> {
        let mut lines = Vec::new();
        if !USUAL_PORTS.contains(&port) {
            let mut ports = self.ports.lock().unwrap();
            if ports.len() < FLAG_ENTRIES || ports.contains_key(&port) {
                let count = ports.entry(port).or_insert(0);
                if *count == 0 {
                    let mail = if MAIL_PORTS.contains(&port) {
                        " (mail)"
                    } else {
                        ""
                    };
                    lines.push(format!(
                        "relay: flag: PC {id}: a stream to port {port}{mail}, from {ip}"
                    ));
                }
                *count += 1;
            }
        }
        let mut users = self.users_hour.lock().unwrap();
        users.retain(|_, at| now.saturating_sub(*at) <= HOUR_MS);
        let before = users.len();
        if users.len() < FLAG_ENTRIES || users.contains_key(&ip) {
            users.insert(ip, now);
        }
        if users.len() > MANY_USERS && before <= MANY_USERS {
            lines.push(format!(
                "relay: flag: PC {id}: {} addresses used it in the last hour",
                users.len()
            ));
        }
        lines
    }

    /// The flags of `GET /pcs`: what looks unusual, to look at, never a
    /// refusal. And the streams by unusual port, and the addresses of the
    /// last hour.
    fn flags(&self, now: u64) -> (Vec<&'static str>, serde_json::Value, usize) {
        let ports = self.ports.lock().unwrap();
        let mut users = self.users_hour.lock().unwrap();
        users.retain(|_, at| now.saturating_sub(*at) <= HOUR_MS);
        let mut flags = Vec::new();
        if ports.keys().any(|p| MAIL_PORTS.contains(p)) {
            flags.push("mail_ports");
        }
        if ports.keys().any(|p| !MAIL_PORTS.contains(p)) {
            flags.push("unusual_ports");
        }
        if users.len() > MANY_USERS {
            flags.push("many_users");
        }
        let ports: serde_json::Map<String, serde_json::Value> = ports
            .iter()
            .map(|(port, count)| (port.to_string(), serde_json::json!(count)))
            .collect();
        (flags, serde_json::Value::Object(ports), users.len())
    }

    fn user(&self, ip: IpAddr, open: bool) {
        let mut users = self.users.lock().unwrap();
        let count = users.entry(ip).or_insert(0);
        if open {
            *count += 1;
        } else {
            *count = count.saturating_sub(1);
            if *count == 0 {
                users.remove(&ip);
            }
        }
    }
}

/// One PC: its password and its idle connections, each held by a task that
/// hands the connection over when asked.
struct Pool {
    secret: String,
    idle: Vec<Idle>,
    arrived: Arc<Notify>,
    stats: Arc<Stats>,
    /// `PC_STREAMS` permits: one held by each stream, from its claim to
    /// its end.
    streams: Arc<Semaphore>,
    /// The address its newest connection came from: the owner's to see
    /// (the log, `GET /pcs`), the one its streams leave from in most homes.
    from: Option<IpAddr>,
    /// When it became connected, in milliseconds since the relay started.
    since: u64,
    /// When a claim last took one of its idle connections.
    taken: u64,
    /// When one of its connections last failed to answer a claim. Until it
    /// is heard from again, it is not connected.
    failed: u64,
    /// The version its newest connection said (0.2.43 and later).
    version: Option<String>,
    /// Why it waits, while its one waiting connection is heard from.
    waiting: Option<Waiting>,
    /// Its newest connection came without the relay's token, from the
    /// public invitation (`--public`): the operator has not invited it.
    public: bool,
    /// A worker reached through `/s/ID/` (`Hello::server`), not a PC: no
    /// container's stream ever goes out through it.
    server: bool,
}

impl Pool {
    /// Connected: an idle connection heard from lately, or all of them
    /// taken a moment ago by a burst and the PC heard from lately. A PC
    /// whose internet fell sends nothing, and stops being connected within
    /// `FRESH_MS`; one whose connection failed a claim, at once.
    fn alive(&mut self, now: u64) -> bool {
        self.idle.retain(|idle| !idle.claim.is_closed());
        let seen = self.stats.seen.load(Ordering::Relaxed);
        if self.failed > seen {
            return false;
        }
        let fresh = |at: u64| now.saturating_sub(at) <= FRESH_MS;
        self.idle
            .iter()
            .any(|idle| fresh(idle.heard.load(Ordering::Relaxed)))
            || (self.taken > 0 && fresh(seen) && now.saturating_sub(self.taken) <= REFILL_MS)
    }

    /// Not connected, and its waiting connection heard from lately: the
    /// code of the wait and the seconds left, when known.
    fn waits(&mut self, now: u64) -> Option<(String, Option<u64>)> {
        if self.alive(now) {
            return None;
        }
        let waiting = self.waiting.as_ref()?;
        let heard = waiting.heard.load(Ordering::Relaxed);
        (now.saturating_sub(heard) <= FRESH_MS).then(|| {
            (
                waiting.code.clone(),
                waiting.resumes_at.map(|at| at.saturating_sub(now) / 1000),
            )
        })
    }
}

pub(crate) struct Relay {
    pools: Mutex<HashMap<String, Pool>>,
    proxy_port: u16,
    /// What every PC must send, when the operator set one.
    token: Option<String>,
    /// What the operator's routes (`/pcs`) ask, when it is not `token`
    /// (`--admin-token-file`; required with TLS).
    admin_token: Option<String>,
    /// The certificate of the two ports, unless `--plain`.
    tls: Option<Arc<crate::tls::Server>>,
    reserve: Duration,
    /// How long a stream over `PC_STREAMS` waits for one to end.
    stream_wait: Duration,
    started: tokio::time::Instant,
    /// Public addresses that may use the proxy (`Net`).
    proxy_from: Vec<Net>,
    /// Connections to the proxy refused for their address since the last
    /// summary, and the last such address.
    refused_from: Mutex<(u64, Option<IpAddr>)>,
    /// PCs may join without the token (`--public`), marked public.
    public: bool,
    /// PCs the operator suspended (`POST /pcs/ID/suspend`): connected, and
    /// no stream goes out through them. In memory: the monitor sends them
    /// again after a restart.
    suspended: Mutex<std::collections::BTreeSet<String>>,
    /// Wrong proxy logins by address, and when the last was, for the last
    /// hour.
    wrong: Mutex<HashMap<IpAddr, (u64, u64)>>,
}

#[derive(Debug, PartialEq, Eq)]
enum ClaimError {
    Login,
    NotConnected,
    /// The PC carries `PC_STREAMS` already, and none ended in time.
    Busy,
}

impl Relay {
    pub(crate) fn new(proxy_port: u16, token: Option<String>) -> Arc<Self> {
        Self::with_reserve(proxy_port, token, RESERVE)
    }

    pub(crate) fn with_reserve(
        proxy_port: u16,
        token: Option<String>,
        reserve: Duration,
    ) -> Arc<Self> {
        Arc::new(Relay {
            pools: Mutex::new(HashMap::new()),
            proxy_port,
            token,
            admin_token: None,
            tls: None,
            reserve,
            stream_wait: CLAIM_WAIT,
            started: tokio::time::Instant::now(),
            proxy_from: Vec::new(),
            refused_from: Mutex::new((0, None)),
            public: false,
            suspended: Mutex::new(Default::default()),
            wrong: Mutex::new(HashMap::new()),
        })
    }

    /// The relay of `run`: `new`, and the public addresses that may use
    /// the proxy.
    pub(crate) fn serving(
        proxy_port: u16,
        token: Option<String>,
        proxy_from: Vec<Net>,
        public: bool,
    ) -> Arc<Self> {
        let mut relay = Self::new(proxy_port, token);
        let inner = Arc::get_mut(&mut relay).expect("a relay nobody holds yet");
        inner.proxy_from = proxy_from;
        inner.public = public;
        relay
    }

    /// `serving`, with the operator's own token and the certificate.
    pub(crate) fn secured(
        mut relay: Arc<Self>,
        admin_token: Option<String>,
        tls: Option<Arc<crate::tls::Server>>,
    ) -> Arc<Self> {
        let inner = Arc::get_mut(&mut relay).expect("a relay nobody holds yet");
        inner.admin_token = admin_token;
        inner.tls = tls;
        relay
    }

    /// What `/pcs` and below ask: the operator's token, or, without one,
    /// the PCs' token (a relay without TLS, as before 0.2.46).
    fn admin_token(&self) -> Option<&str> {
        self.admin_token.as_deref().or(self.token.as_deref())
    }

    /// What a server sends in its greeting instead of the PCs' token
    /// (0.2.50): derived from the operator's token, so the relay needs no
    /// third one, the monitor makes a server's install line by itself, and a
    /// server that leaks it gives away no PC's password and no list. A PC's
    /// token never makes a server: a client's PC could then take the id of
    /// a server that is away and read the requests meant for it.
    fn servers_token(&self) -> Option<String> {
        self.admin_token().map(servers_token)
    }

    /// The token of the one server `id` (0.3.1, `server_token`): what the
    /// monitor puts in a new server's line, so a machine that is not the
    /// operator's (a client's VM) can join as its own id and no other.
    fn server_token(&self, id: &str) -> Option<String> {
        self.admin_token().map(|admin| server_token(admin, id))
    }

    /// The connection as the relay speaks on it: TLS when it has a
    /// certificate and `tls` is asked, plain otherwise. `None` when the
    /// handshake failed (said at most once a minute).
    async fn wrap(&self, stream: TcpStream, tls: bool) -> Option<crate::tls::Stream> {
        let _ = stream.set_nodelay(true);
        match (&self.tls, tls) {
            (Some(server), true) => server.accept(stream).await.ok(),
            _ => Some(Box::new(stream)),
        }
    }

    fn is_suspended(&self, id: &str) -> bool {
        self.suspended.lock().unwrap().contains(id)
    }

    /// A wrong proxy login from `ip`. The log line, once it reaches
    /// `WRONG_LOGINS` in the hour.
    fn wrong_login(&self, ip: IpAddr) -> Option<String> {
        let now = self.now_ms();
        let mut wrong = self.wrong.lock().unwrap();
        wrong.retain(|_, (_, at)| now.saturating_sub(*at) <= HOUR_MS);
        if wrong.len() >= FLAG_ENTRIES && !wrong.contains_key(&ip) {
            return None;
        }
        let entry = wrong.entry(ip).or_insert((0, now));
        entry.0 += 1;
        entry.1 = now;
        (entry.0 == WRONG_LOGINS).then(|| {
            format!("relay: flag: {ip}: {WRONG_LOGINS} wrong proxy logins in the last hour")
        })
    }

    /// The addresses with `WRONG_LOGINS` or more in the last hour.
    fn suspects(&self) -> Vec<serde_json::Value> {
        let now = self.now_ms();
        let mut wrong = self.wrong.lock().unwrap();
        wrong.retain(|_, (_, at)| now.saturating_sub(*at) <= HOUR_MS);
        let mut list: Vec<_> = wrong
            .iter()
            .filter(|(_, (count, _))| *count >= WRONG_LOGINS)
            .map(|(ip, (count, at))| {
                serde_json::json!({
                    "from": ip.to_string(),
                    "wrong_logins": count,
                    "last_secs_ago": now.saturating_sub(*at) / 1000,
                })
            })
            .collect();
        list.sort_by_key(|v| std::cmp::Reverse(v["wrong_logins"].as_u64()));
        list
    }

    /// Whether a connection from `ip` may use the proxy: a private address,
    /// or one of `--proxy-from`. A refusal is counted for the summary.
    fn admits(&self, ip: IpAddr) -> bool {
        if !crate::internet::is_public(ip) || self.proxy_from.iter().any(|net| net.contains(ip)) {
            return true;
        }
        let mut refused = self.refused_from.lock().unwrap();
        refused.0 += 1;
        refused.1 = Some(ip);
        false
    }

    /// The summary's line for the refused addresses, once a minute when
    /// there were any.
    fn refused_line(&self) -> Option<String> {
        let (count, last) = std::mem::take(&mut *self.refused_from.lock().unwrap());
        let last = last?;
        Some(format!(
            "relay: proxy refused {count} connection(s) from public addresses not in --proxy-from, the last from {last}"
        ))
    }

    /// A place among the PC's `PC_STREAMS`, held until the stream ends.
    async fn stream_permit(
        &self,
        id: &str,
        secret: &str,
    ) -> Result<OwnedSemaphorePermit, ClaimError> {
        let (streams, stats) = {
            let pools = self.pools.lock().unwrap();
            // A server's connections carry its API's requests, never a
            // container's stream: its id is no login of the proxy.
            let pool = pools
                .get(id)
                .filter(|pool| !pool.server && same(&pool.secret, secret))
                .ok_or(ClaimError::Login)?;
            (pool.streams.clone(), pool.stats.clone())
        };
        match tokio::time::timeout(self.stream_wait, streams.acquire_owned()).await {
            Ok(Ok(permit)) => Ok(permit),
            _ => {
                stats.busy.fetch_add(1, Ordering::Relaxed);
                let at = self.started.elapsed().as_millis().min(u64::MAX as u128) as u64;
                stats.busy_at.store(at.max(1), Ordering::Relaxed);
                Err(ClaimError::Busy)
            }
        }
    }

    #[cfg(test)]
    fn with_stream_wait(proxy_port: u16, stream_wait: Duration) -> Arc<Self> {
        let mut relay = Self::new(proxy_port, None);
        Arc::get_mut(&mut relay).unwrap().stream_wait = stream_wait;
        relay
    }

    fn now_ms(&self) -> u64 {
        self.started.elapsed().as_millis() as u64
    }

    /// Takes in an idle connection, or says why not. A new password for an
    /// id is taken only when none of its connections is alive and none was
    /// for `reserve`. The `bool` is whether the PC was not connected before.
    #[cfg(test)]
    #[allow(clippy::type_complexity)]
    fn register(
        &self,
        id: &str,
        secret: &str,
        from: Option<IpAddr>,
    ) -> Result<
        (
            oneshot::Receiver<oneshot::Sender<Link>>,
            Arc<AtomicU64>,
            Arc<Stats>,
            bool,
        ),
        &'static str,
    > {
        self.register_as(id, secret, from, &Hello::default(), false)
    }

    /// `register`, with what the PC said of itself. A connection of a PC
    /// that waits is kept apart and never claimed; the PC's first idle
    /// connection after it ends the wait.
    #[allow(clippy::type_complexity)]
    fn register_as(
        &self,
        id: &str,
        secret: &str,
        from: Option<IpAddr>,
        hello: &Hello,
        public: bool,
    ) -> Result<
        (
            oneshot::Receiver<oneshot::Sender<Link>>,
            Arc<AtomicU64>,
            Arc<Stats>,
            bool,
        ),
        &'static str,
    > {
        let now = self.now_ms();
        let mut pools = self.pools.lock().unwrap();
        let fresh_pool = !pools.contains_key(id);
        let pool = pools.entry(id.to_string()).or_insert_with(|| Pool {
            secret: secret.to_string(),
            idle: Vec::new(),
            arrived: Arc::new(Notify::new()),
            stats: Arc::new(Stats::default()),
            streams: Arc::new(Semaphore::new(PC_STREAMS)),
            from: None,
            since: 0,
            taken: 0,
            failed: 0,
            version: None,
            waiting: None,
            public,
            server: hello.server,
        });
        let first = !pool.alive(now);
        if !same(&pool.secret, secret) || pool.server != hello.server {
            let alive = !pool.idle.is_empty() || pool.stats.open.load(Ordering::Relaxed) > 0;
            let quiet_ms = now.saturating_sub(pool.stats.seen.load(Ordering::Relaxed));
            if alive || (!fresh_pool && quiet_ms < self.reserve.as_millis() as u64) {
                return Err("id in use by another PC");
            }
            pool.secret = secret.to_string();
            pool.server = hello.server;
        }
        if pool.idle.len() >= IDLE_MAX {
            return Err("too many connections");
        }
        let (tx, rx) = oneshot::channel();
        let heard = Arc::new(AtomicU64::new(now));
        pool.stats.seen.store(now, Ordering::Relaxed);
        if from.is_some() {
            pool.from = from;
        }
        pool.public = public;
        if hello.version.is_some() {
            pool.version = hello.version.clone();
        }
        if let Some((code, resumes)) = &hello.wait {
            pool.waiting = Some(Waiting {
                code: code.clone(),
                resumes_at: resumes.map(|secs| now.saturating_add(secs.saturating_mul(1000))),
                heard: heard.clone(),
                _claim: tx,
            });
            return Ok((rx, heard, pool.stats.clone(), false));
        }
        pool.waiting = None;
        pool.failed = 0;
        if first {
            pool.since = now;
        }
        pool.idle.push(Idle {
            claim: tx,
            heard: heard.clone(),
        });
        pool.arrived.notify_one();
        Ok((rx, heard, pool.stats.clone(), first))
    }

    /// An idle connection of the PC `id`, when `secret` is its password:
    /// the newest one heard from lately, else the newest. Waits up to
    /// `wait` for one.
    async fn claim(
        &self,
        id: &str,
        secret: &str,
        wait: Duration,
    ) -> Result<(Link, Arc<Stats>), ClaimError> {
        let deadline = tokio::time::Instant::now() + wait;
        loop {
            let (next, arrived, stats) = {
                let now = self.now_ms();
                let mut pools = self.pools.lock().unwrap();
                let pool = pools
                    .get_mut(id)
                    .filter(|pool| same(&pool.secret, secret))
                    .ok_or(ClaimError::Login)?;
                pool.idle.retain(|idle| !idle.claim.is_closed());
                let pick = pool
                    .idle
                    .iter()
                    .rposition(|idle| {
                        now.saturating_sub(idle.heard.load(Ordering::Relaxed)) <= FRESH_MS
                    })
                    .or_else(|| pool.idle.len().checked_sub(1));
                if pick.is_some() {
                    pool.taken = now.max(1);
                }
                (
                    pick.map(|i| pool.idle.remove(i)),
                    pool.arrived.clone(),
                    pool.stats.clone(),
                )
            };
            match next {
                Some(idle) => {
                    let (tx, rx) = oneshot::channel();
                    if idle.claim.send(tx).is_ok() {
                        if let Ok(link) = rx.await {
                            return Ok((link, stats));
                        }
                    }
                }
                None => {
                    if tokio::time::timeout_at(deadline, arrived.notified())
                        .await
                        .is_err()
                    {
                        return Err(ClaimError::NotConnected);
                    }
                }
            }
        }
    }

    /// The PC's state, for `GET /status` with its login.
    fn status(&self, id: &str, secret: &str) -> Option<serde_json::Value> {
        let now = self.now_ms();
        let mut pools = self.pools.lock().unwrap();
        let pool = pools
            .get_mut(id)
            .filter(|pool| !pool.server && same(&pool.secret, secret))?;
        Some(pool_state(id, pool, now))
    }

    /// One of the PC's connections did not answer a claim: it is not
    /// connected until it is heard from again.
    fn failed(&self, id: &str) {
        let now = self.now_ms().max(1);
        if let Some(pool) = self.pools.lock().unwrap().get_mut(id) {
            pool.failed = now;
        }
    }

    /// The first PC of `names`, in order, that is connected now
    /// (`Pool::alive`) and has a place among its streams, leaving out
    /// `skip`; `None` while none has. Every PC of the login the relay
    /// knows must have `secret`; one it does not know yet (not connected
    /// since the relay started) is passed over.
    fn choose(
        &self,
        names: &[&str],
        secret: &str,
        skip: &[String],
    ) -> Result<Option<String>, ClaimError> {
        let now = self.now_ms();
        let mut pools = self.pools.lock().unwrap();
        let mut known = false;
        let mut chosen = None;
        for name in names {
            let Some(pool) = pools.get_mut(*name).filter(|pool| !pool.server) else {
                continue;
            };
            if !same(&pool.secret, secret) {
                return Err(ClaimError::Login);
            }
            known = true;
            if chosen.is_none()
                && !skip.iter().any(|s| s == name)
                && !self.is_suspended(name)
                && pool.streams.available_permits() > 0
                && pool.alive(now)
            {
                chosen = Some(name.to_string());
            }
        }
        if known {
            Ok(chosen)
        } else {
            Err(ClaimError::Login)
        }
    }

    /// `choose`, waiting until `deadline` for one of them. When none came,
    /// each connected PC that had no place counts the refusal (`busy`).
    // shortcut: looks again every GROUP_RETRY instead of waiting on each
    // PC's `arrived`; enough for 16 PCs, upgrade if groups grow large.
    async fn pick(
        &self,
        names: &[&str],
        secret: &str,
        skip: &[String],
        deadline: tokio::time::Instant,
    ) -> Result<String, ClaimError> {
        loop {
            if let Some(name) = self.choose(names, secret, skip)? {
                return Ok(name);
            }
            if tokio::time::Instant::now() >= deadline {
                let now = self.now_ms();
                let mut pools = self.pools.lock().unwrap();
                for name in names {
                    if let Some(pool) = pools.get_mut(*name) {
                        if pool.streams.available_permits() == 0 && pool.alive(now) {
                            pool.stats.busy.fetch_add(1, Ordering::Relaxed);
                            pool.stats.busy_at.store(now.max(1), Ordering::Relaxed);
                        }
                    }
                }
                return Err(ClaimError::NotConnected);
            }
            tokio::time::sleep(GROUP_RETRY).await;
        }
    }

    /// A place among the PC's streams now, or `None`.
    fn try_permit(&self, id: &str) -> Option<OwnedSemaphorePermit> {
        let pools = self.pools.lock().unwrap();
        pools.get(id)?.streams.clone().try_acquire_owned().ok()
    }

    /// `GET /status` with a login of several PCs: the one a new stream
    /// takes now, and each of them.
    fn group_status(&self, names: &[&str], secret: &str) -> Option<serde_json::Value> {
        let using = self.choose(names, secret, &[]).ok()?;
        let now = self.now_ms();
        let mut pools = self.pools.lock().unwrap();
        let pcs: Vec<serde_json::Value> = names
            .iter()
            .map(
                |name| match pools.get_mut(*name).filter(|pool| !pool.server) {
                    Some(pool) => pool_state(name, pool, now),
                    None => serde_json::json!({"id": name, "connected": false}),
                },
            )
            .collect();
        Some(serde_json::json!({
            "id": names.join("+"),
            "connected": using.is_some(),
            "using": using,
            "pcs": pcs,
        }))
    }

    /// Every PC the relay knows, connected first, for `GET /pcs`. Never a
    /// password or an address.
    fn pcs(&self) -> serde_json::Value {
        let now = self.now_ms();
        let mut pools = self.pools.lock().unwrap();
        let mut servers: Vec<serde_json::Value> = pools
            .iter_mut()
            .filter(|(_, pool)| pool.server)
            .map(|(id, pool)| {
                let mut state = pool_state(id, pool, now);
                state["suspended"] = serde_json::json!(self.is_suspended(id));
                state
            })
            .collect();
        let mut list: Vec<serde_json::Value> = pools
            .iter_mut()
            .filter(|(_, pool)| !pool.server)
            .map(|(id, pool)| {
                let mut state = pool_state(id, pool, now);
                let (flags, ports, users_hour) = pool.stats.flags(now);
                state["public"] = serde_json::json!(pool.public);
                state["suspended"] = serde_json::json!(self.is_suspended(id));
                state["flags"] = serde_json::json!(flags);
                state["ports"] = ports;
                state["users_hour"] = serde_json::json!(users_hour);
                state
            })
            .collect();
        let order = |pc: &serde_json::Value| {
            (
                pc["connected"] != true,
                pc["id"].as_str().map(str::to_owned),
            )
        };
        list.sort_by_key(order);
        servers.sort_by_key(order);
        // The servers apart (0.2.50): a monitor of before takes the list of
        // `pcs` as PCs only.
        let mut answer = serde_json::json!({
            "pcs": list,
            "servers": servers,
            "suspects": self.suspects(),
        });
        if let Some(tls) = &self.tls {
            answer["certificate"] = serde_json::json!({
                "expires": crate::status::unix_to_iso(tls.not_after()),
                "days_left": tls.days_left(),
                "sha256": tls.fingerprint(),
            });
        }
        answer
    }

    /// One line per PC whose numbers changed: `id: idle N, open M`, and
    /// one for a PC that is no longer connected.
    fn summary(&self, last: &mut HashMap<String, (usize, usize, u64, bool)>) -> Vec<String> {
        let ms = self.now_ms();
        let mut pools = self.pools.lock().unwrap();
        let mut lines = Vec::new();
        for (id, pool) in pools.iter_mut() {
            let alive = pool.alive(ms);
            let waits = pool.waits(ms).is_some();
            let stats = &pool.stats;
            let now = (
                pool.idle.len(),
                stats.open.load(Ordering::Relaxed),
                stats.busy.load(Ordering::Relaxed),
                alive,
            );
            let before = last.get(id).copied();
            if before.map(|b| (b.0, b.1, b.2)) != Some((now.0, now.1, now.2)) {
                let busy = match now.2 {
                    0 => String::new(),
                    n => format!(", {n} refused at {PC_STREAMS} streams"),
                };
                lines.push(format!(
                    "relay: {} {id}: {} idle, {} open{busy}",
                    kind(pool.server),
                    now.0,
                    now.1
                ));
            }
            // Every PC was connected when the relay first saw it. One that
            // waits said so when it began to.
            if before.is_none_or(|b| b.3) && !alive && !waits {
                let quiet = ms.saturating_sub(stats.seen.load(Ordering::Relaxed)) / 1000;
                lines.push(format!(
                    "relay: {} {id} disconnected, last heard {quiet}s ago",
                    kind(pool.server)
                ));
            }
            last.insert(id.clone(), now);
        }
        lines.sort();
        lines
    }
}

fn pool_state(id: &str, pool: &mut Pool, now: u64) -> serde_json::Value {
    let alive = pool.alive(now);
    let waits = pool.waits(now);
    let stats = &pool.stats;
    serde_json::json!({
        "id": id,
        "connected": alive,
        // 0.2.43 and later: its version, and, while it is not connected
        // because the person at it paused it, its battery is low, a
        // presentation runs, the network is metered or its day's data is
        // used, the code of that wait and the seconds until it ends.
        "version": pool.version,
        "waiting": waits.map(|(code, secs)| serde_json::json!({"code": code, "resumes_secs": secs})),
        // The address it dials from, and for how long it is connected.
        "from": pool.from.map(|ip| ip.to_string()),
        "connected_secs": alive.then(|| now.saturating_sub(pool.since) / 1000),
        // How many addresses (the operator's containers) use it now.
        "users": stats.users.lock().unwrap().len(),
        "idle": pool.idle.len(),
        "open": stats.open.load(Ordering::Relaxed),
        "streams": PC_STREAMS - pool.streams.available_permits(),
        "busy": stats.busy.load(Ordering::Relaxed),
        // Whether the limit pinches now or did once, a week ago.
        "busy_secs_ago": match stats.busy_at.load(Ordering::Relaxed) {
            0 => None,
            at => Some(now.saturating_sub(at) / 1000),
        },
        "seen_secs_ago": now.saturating_sub(stats.seen.load(Ordering::Relaxed)) / 1000,
        "sent_bytes": stats.sent.load(Ordering::Relaxed),
        "received_bytes": stats.received.load(Ordering::Relaxed),
    })
}

/// The servers' token of a relay whose operator token is `admin`: HMAC-SHA256
/// of a fixed text, in hex. Any server id joins with it: the lines of 0.2.50
/// to 0.3.0, on the operator's own machines.
pub(crate) fn servers_token(admin: &str) -> String {
    hmac_hex(admin, b"shutup-and-run servers 1")
}

/// The token of one server (0.3.1): HMAC-SHA256 of a fixed text and its id.
/// It joins as that id only, so a server on a machine that is not the
/// operator's cannot take the id of another one that is away and read the
/// requests, tokens included, meant for it. The monitor, which holds
/// `admin`, computes it for a new server's line.
pub(crate) fn server_token(admin: &str, id: &str) -> String {
    hmac_hex(admin, format!("shutup-and-run server 1 {id}").as_bytes())
}

fn hmac_hex(admin: &str, text: &[u8]) -> String {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, admin.as_bytes());
    let tag = ring::hmac::sign(&key, text);
    tag.as_ref().iter().map(|b| format!("{b:02x}")).collect()
}

/// How the log names one of the relay's own: a PC that lends its
/// connection, or a server reached through it.
fn kind(server: bool) -> &'static str {
    if server {
        "server"
    } else {
        "PC"
    }
}

fn same(a: &str, b: &str) -> bool {
    use subtle::ConstantTimeEq;
    a.len() == b.len() && bool::from(a.as_bytes().ct_eq(b.as_bytes()))
}

async fn summaries(relay: Arc<Relay>) {
    let mut last = HashMap::new();
    loop {
        tokio::time::sleep(SUMMARY_EVERY).await;
        for line in relay.summary(&mut last) {
            println!("{line}");
        }
        if let Some(line) = relay.refused_line() {
            println!("{line}");
        }
    }
}

// ---------------------------------------------------------------------------
// PCs

#[cfg(test)]
mod tests;
