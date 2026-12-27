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

pub(crate) async fn accept_agents(relay: Arc<Relay>, listener: TcpListener) {
    let mut said = None;
    loop {
        let Some((stream, peer)) = accepted(listener.accept().await, &mut said).await else {
            continue;
        };
        let relay = relay.clone();
        tokio::spawn(async move {
            if let Some(stream) = relay.wrap(stream, true).await {
                agent(relay, stream, peer).await
            }
        });
    }
}

/// The new connection, or `None` after a pause when `accept` failed. Says
/// why at most once a minute.
async fn accepted(
    result: std::io::Result<(TcpStream, SocketAddr)>,
    said: &mut Option<tokio::time::Instant>,
) -> Option<(TcpStream, SocketAddr)> {
    match result {
        Ok(accepted) => Some(accepted),
        Err(e) => {
            if said.is_none_or(|at| at.elapsed() >= SUMMARY_EVERY) {
                println!("relay: cannot take a connection: {e}");
                *said = Some(tokio::time::Instant::now());
            }
            tokio::time::sleep(ACCEPT_PAUSE).await;
            None
        }
    }
}

/// Raises the soft limit of open files to the hard one. Each stream is two
/// of them here and on a PC, and a systemd unit or a container starts at
/// 1024 unless told otherwise. Says the limit when it stays under
/// `wanted`.
pub(crate) fn raise_open_files(wanted: u64) {
    #[cfg(unix)]
    {
        let mut limit = libc::rlimit {
            rlim_cur: 0,
            rlim_max: 0,
        };
        // SAFETY: getrlimit and setrlimit only read and write `limit`.
        unsafe {
            if libc::getrlimit(libc::RLIMIT_NOFILE, &mut limit) != 0 {
                return;
            }
            if limit.rlim_cur < limit.rlim_max {
                let raised = libc::rlimit {
                    rlim_cur: limit.rlim_max,
                    rlim_max: limit.rlim_max,
                };
                if libc::setrlimit(libc::RLIMIT_NOFILE, &raised) == 0 {
                    limit.rlim_cur = limit.rlim_max;
                }
            }
        }
        #[allow(clippy::useless_conversion)]
        let now = u64::try_from(limit.rlim_cur).unwrap_or(u64::MAX);
        if now < wanted {
            println!("open files limited to {now}: each stream takes two (LimitNOFILE=65536, or ulimits nofile)");
        }
    }
    #[cfg(not(unix))]
    let _ = wanted;
}

/// The PC's id, secret and what it says of itself from its greeting, or
/// why it is refused.
/// `greeting`, and whether the PC came without the token to a relay that
/// takes such PCs (`--public`): it joined from the public invitation.
fn joining(
    hello: &str,
    token: Option<&str>,
    public: bool,
) -> Result<(String, String, Hello, bool), &'static str> {
    match greeting(hello, token) {
        Ok((id, secret, about)) => Ok((id, secret, about, false)),
        Err(why) if public && token.is_some() => {
            let (id, secret, about) = greeting(hello, None)?;
            // Only a PC that sent no token: a wrong one is still wrong.
            let words = hello.split(' ').filter(|w| !w.contains('=')).count();
            if words == 3 {
                Ok((id, secret, about, true))
            } else {
                Err(why)
            }
        }
        Err(why) => Err(why),
    }
}

/// `joining`, for a PC or a server: a server sends the servers' token,
/// never comes from the public invitation, and needs a relay with an
/// operator token.
fn admitted(relay: &Relay, hello: &str) -> Result<(String, String, Hello, bool), &'static str> {
    let (_, _, about) = greeting(hello, None)?;
    if !about.server {
        return joining(hello, relay.token.as_deref(), relay.public);
    }
    let token = relay
        .servers_token()
        .ok_or("this relay takes no servers: it has no operator token")?;
    let (id, _, _) = greeting(hello, None)?;
    let own = relay.server_token(&id).unwrap_or_default();
    let (id, secret, about) = greeting(hello, Some(&own))
        .or_else(|_| greeting(hello, Some(&token)))
        .map_err(|_| "wrong or missing servers' token")?;
    Ok((id, secret, about, false))
}

fn greeting(hello: &str, token: Option<&str>) -> Result<(String, String, Hello), &'static str> {
    let mut words: Vec<&str> = hello.split(' ').collect();
    let about = match words.last() {
        Some(word) if word.contains('=') && words.len() > 3 => {
            let about = Hello::parse(word).ok_or("not a shutup-and-run PC")?;
            words.pop();
            about
        }
        _ => Hello::default(),
    };
    let (id, secret, given) = match words.as_slice() {
        [word, ..] if *word == "SAR1" => {
            return Err("this PC runs shutup-and-run 0.2.26: update it");
        }
        [word, id, secret] if *word == HELLO => (*id, *secret, None),
        [word, id, secret, given] if *word == HELLO => (*id, *secret, Some(*given)),
        _ => return Err("not a shutup-and-run PC"),
    };
    if !valid_word(id, 1..=64) || !valid_word(secret, 16..=128) {
        return Err("not a shutup-and-run PC");
    }
    if let Some(token) = token {
        if !given.is_some_and(|given| same(given, token)) {
            return Err("wrong or missing relay token");
        }
    }
    Ok((id.to_string(), secret.to_string(), about))
}

async fn agent(relay: Arc<Relay>, stream: crate::tls::Stream, peer: SocketAddr) {
    let mut link = BufReader::new(stream);
    let Ok(Ok(hello)) = tokio::time::timeout(REPLY_TIMEOUT, read_line(&mut link)).await else {
        return;
    };
    // The owner's monitor, from outside: the proxy port is not reachable
    // there, on purpose. The list, with the relay's token, and a server's
    // API, with that server's own (0.2.50).
    if is_http(&hello) {
        let Ok(Ok(rest)) = tokio::time::timeout(REPLY_TIMEOUT, read_head(&mut link)).await else {
            return;
        };
        let lines: Vec<String> = std::iter::once(hello).chain(rest).collect();
        if server_path(&lines[0]).is_some() {
            return to_server(&relay, link, &lines, peer.ip()).await;
        }
        return match parse_head(&lines) {
            Ok(Request {
                admin: Some(admin),
                bearer,
                ..
            }) => answer_admin(&relay, &mut link, bearer, admin).await,
            _ => answer(&mut link, "404 Not Found", "", "only /pcs on this port").await,
        };
    }
    let registered = admitted(&relay, &hello).and_then(|(id, secret, about, public)| {
        relay
            .register_as(&id, &secret, Some(peer.ip()), &about, public)
            .map(|registered| (id, about, registered, public))
    });
    let (claimed, heard, stats) = match registered {
        Ok((id, about, (claimed, heard, stats, first), public)) => {
            if let Some((code, _)) = &about.wait {
                println!("relay: PC {id} waits: {code}");
            } else if first {
                let public = if public { " (public invitation)" } else { "" };
                println!(
                    "relay: {} {id} connected from {}{public}",
                    kind(about.server),
                    peer.ip()
                );
            }
            (claimed, heard, stats)
        }
        Err(reason) => {
            let who = if hello.contains(",k=server") {
                "a server"
            } else {
                "a PC"
            };
            println!("relay: refused {who} from {}: {reason}", peer.ip());
            let _ = link.write_all(format!("NO {reason}\n").as_bytes()).await;
            return;
        }
    };
    if link
        .write_all(format!("OK {}\n", relay.proxy_port).as_bytes())
        .await
        .is_err()
    {
        return;
    }
    hold_idle(&relay, link, claimed, &heard, &stats).await;
}

enum Event {
    Claimed(Result<oneshot::Sender<Link>, oneshot::error::RecvError>),
    Read(Result<Result<bool, String>, tokio::time::error::Elapsed>),
}

/// Answers the PC's pings until a container claims the connection.
async fn hold_idle(
    relay: &Relay,
    mut link: Link,
    mut claimed: oneshot::Receiver<oneshot::Sender<Link>>,
    heard: &AtomicU64,
    stats: &Stats,
) {
    let mut buf = Vec::new();
    loop {
        let event = tokio::select! {
            claim = &mut claimed => Event::Claimed(claim),
            read = tokio::time::timeout(SILENT_MAX, read_until_capped(&mut link, &mut buf)) => Event::Read(read),
        };
        match event {
            Event::Claimed(Ok(reply)) => {
                let _ = reply.send(link);
                return;
            }
            Event::Claimed(Err(_)) => return,
            Event::Read(Ok(Ok(true))) => {
                if take_line(&mut buf) != "P" || link.write_all(b"P\n").await.is_err() {
                    return;
                }
                let now = relay.now_ms();
                heard.store(now, Ordering::Relaxed);
                stats.seen.store(now, Ordering::Relaxed);
            }
            Event::Read(_) => return,
        }
    }
}

// ---------------------------------------------------------------------------
// Containers

pub(crate) async fn accept_proxy(
    relay: Arc<Relay>,
    listener: TcpListener,
    login: Option<(String, String)>,
) {
    let mut said = None;
    loop {
        let Some((stream, peer)) = accepted(listener.accept().await, &mut said).await else {
            continue;
        };
        let relay = relay.clone();
        let login = login.clone();
        tokio::spawn(async move {
            // An --open port stays plain: it answers private addresses only.
            let tls = login.is_none();
            if let Some(stream) = relay.wrap(stream, tls).await {
                let secure = tls && relay.tls.is_some();
                proxy(relay, stream, peer.ip(), login, secure).await
            }
        });
    }
}

struct Request {
    connect: bool,
    /// `GET /status`, sent to the relay itself: the PC's state.
    status: bool,
    /// `/pcs` and below, sent to the relay itself, for the operator.
    admin: Option<Admin>,
    /// `Authorization: Bearer`, read only for `GET /pcs`.
    bearer: Option<String>,
    target: String,
    /// The head to send on, for a plain `http://` request.
    head: Vec<u8>,
    login: Option<(String, String)>,
}

/// The request's head: `CONNECT host:port`, or `GET http://host/path` turned
/// into `GET /path` with the proxy's own headers left out.
fn parse_head(lines: &[String]) -> Result<Request, &'static str> {
    let first = lines.first().ok_or("empty request")?;
    let parts: Vec<&str> = first.split(' ').collect();
    let [method, uri, version] = parts.as_slice() else {
        return Err("bad request line");
    };
    let mut login = None;
    let mut site_login = None;
    let mut bearer = None;
    let mut kept = Vec::new();
    let basic = |value: &str| {
        value
            .trim()
            .strip_prefix("Basic ")
            .and_then(|b64| {
                base64::engine::general_purpose::STANDARD
                    .decode(b64.trim())
                    .ok()
            })
            .and_then(|raw| String::from_utf8(raw).ok())
            .and_then(|text| {
                text.split_once(':')
                    .map(|(user, pass)| (user.to_string(), pass.to_string()))
            })
    };
    for line in &lines[1..] {
        let Some((name, value)) = line.split_once(':') else {
            continue;
        };
        let name_lower = name.trim().to_ascii_lowercase();
        match name_lower.as_str() {
            "proxy-authorization" => login = basic(value),
            // The site's own login, sent on; read only for `GET /status`.
            "authorization" => {
                site_login = basic(value);
                bearer = value
                    .trim()
                    .strip_prefix("Bearer ")
                    .map(|t| t.trim().to_string());
                kept.push(line.clone());
            }
            "proxy-connection" | "connection" | "keep-alive" => {}
            _ => kept.push(line.clone()),
        }
    }
    if let Some(admin) = Admin::parse(method, uri) {
        return Ok(Request {
            connect: false,
            status: false,
            admin: Some(admin),
            target: String::new(),
            head: Vec::new(),
            login: None,
            bearer,
        });
    }
    if *method == "GET" && *uri == "/status" {
        return Ok(Request {
            connect: false,
            status: true,
            admin: None,
            target: String::new(),
            head: Vec::new(),
            login: login.or(site_login),
            bearer,
        });
    }
    if *method == "CONNECT" {
        if !valid_target(uri) {
            return Err("CONNECT needs host:port");
        }
        return Ok(Request {
            connect: true,
            status: false,
            admin: None,
            target: uri.to_string(),
            head: Vec::new(),
            login,
            bearer: None,
        });
    }
    let rest = uri
        .strip_prefix("http://")
        .ok_or("only CONNECT and http:// URLs")?;
    let (authority, path) = match rest.find('/') {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, "/"),
    };
    let target = if authority
        .rsplit_once(':')
        .is_some_and(|(_, p)| p.parse::<u16>().is_ok())
    {
        authority.to_string()
    } else {
        format!("{authority}:80")
    };
    if !valid_target(&target) {
        return Err("bad host");
    }
    // One request per connection: a client must not reuse it for another site.
    let mut head = format!("{method} {path} {version}\r\n");
    for line in kept {
        head.push_str(&line);
        head.push_str("\r\n");
    }
    head.push_str("Connection: close\r\n\r\n");
    Ok(Request {
        connect: false,
        status: false,
        admin: None,
        target,
        head: head.into_bytes(),
        login,
        bearer: None,
    })
}

async fn read_head(client: &mut Link) -> Result<Vec<String>, &'static str> {
    let mut lines = Vec::new();
    let mut total = 0;
    loop {
        let mut line = String::new();
        let n = (&mut *client)
            .take((HEAD_MAX - total) as u64)
            .read_line(&mut line)
            .await
            .map_err(|_| "read error")?;
        if n == 0 {
            return Err("closed or too long");
        }
        total += n;
        let line = line.trim_end_matches(['\r', '\n']).to_string();
        if line.is_empty() {
            return Ok(lines);
        }
        lines.push(line);
    }
}

async fn answer(client: &mut Link, status: &str, extra: &str, text: &str) {
    let body = format!("{text}\n");
    let _ = client
        .write_all(
            format!(
                "HTTP/1.1 {status}\r\n{extra}Content-Type: text/plain\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await;
}

async fn answer_json(client: &mut Link, value: &serde_json::Value) {
    let body = format!("{value}\n");
    let _ = client
        .write_all(
            format!(
                "HTTP/1.1 200 OK\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}",
                body.len()
            )
            .as_bytes(),
        )
        .await;
}

/// What the operator asks the relay, with its token as a bearer:
/// `GET /pcs`, the list; `GET /pcs/ID/secret`, a PC's password, to use a
/// PC that joined from the public invitation (the monitor's Approve);
/// `POST /pcs/ID/suspend` and `/resume`.
#[derive(Debug, PartialEq, Eq)]
enum Admin {
    List,
    Secret(String),
    Suspend(String),
    Resume(String),
}

impl Admin {
    fn parse(method: &str, uri: &str) -> Option<Admin> {
        if method == "GET" && uri == "/pcs" {
            return Some(Admin::List);
        }
        let rest = uri.strip_prefix("/pcs/")?;
        let (id, action) = rest.split_once('/')?;
        if !valid_word(id, 1..=64) {
            return None;
        }
        let id = id.to_string();
        match (method, action) {
            ("GET", "secret") => Some(Admin::Secret(id)),
            ("POST", "suspend") => Some(Admin::Suspend(id)),
            ("POST", "resume") => Some(Admin::Resume(id)),
            _ => None,
        }
    }
}

async fn answer_admin(relay: &Relay, client: &mut Link, bearer: Option<String>, admin: Admin) {
    match (relay.admin_token(), &bearer) {
        (Some(token), Some(given)) if same(token, given) => {
            let known = |id: &str| {
                relay
                    .pools
                    .lock()
                    .unwrap()
                    .get(id)
                    // A server's password is no one's to take: with it, a
                    // machine could stand in for the server.
                    .filter(|p| !p.server)
                    .map(|p| p.secret.clone())
            };
            match admin {
                Admin::List => answer_json(client, &relay.pcs()).await,
                Admin::Secret(id) => match known(&id) {
                    Some(secret) => {
                        println!("relay: the operator took the password of PC {id}");
                        answer_json(client, &serde_json::json!({"id": id, "secret": secret})).await
                    }
                    None => answer(client, "404 Not Found", "", "no PC with that id").await,
                },
                Admin::Suspend(id) => {
                    if relay.suspended.lock().unwrap().insert(id.clone()) {
                        println!("relay: {id} suspended by the operator");
                    }
                    answer_json(client, &serde_json::json!({"id": id, "suspended": true})).await
                }
                Admin::Resume(id) => {
                    if relay.suspended.lock().unwrap().remove(&id) {
                        println!("relay: {id} resumed by the operator");
                    }
                    answer_json(client, &serde_json::json!({"id": id, "suspended": false})).await
                }
            }
        }
        (None, _) => {
            answer(
                client,
                "404 Not Found",
                "",
                "/pcs needs a relay with a token (--admin-token-file or SHUTUP_AND_RUN_RELAY_ADMIN_TOKEN)",
            )
            .await
        }
        _ => {
            answer(
                client,
                "401 Unauthorized",
                "WWW-Authenticate: Bearer realm=\"shutup-and-run\"\r\n",
                "Authorization: Bearer <the relay's operator token>",
            )
            .await
        }
    }
}

/// Why a stream did not open: the login, or an answer to give.
enum Refused {
    Login,
    Status(&'static str, String),
}

/// A stream open on a PC, its place among the PC's streams, and its stats.
type Opened = (String, OwnedSemaphorePermit, Link, Arc<Stats>);

/// Sends `C target` on a claimed connection: `true` when the PC says `A`.
async fn ask_pc(link: &mut Link, target: &str) -> bool {
    ask_line(link, &format!("C {target}\n")).await
}

/// Sends one line on a claimed connection: `true` when the other end says
/// `A` at once.
async fn ask_line(link: &mut Link, line: &str) -> bool {
    link.write_all(line.as_bytes()).await.is_ok()
        && matches!(
            tokio::time::timeout(ACK_TIMEOUT, next_line(link)).await,
            Ok(Ok(line)) if line == "A"
        )
}

/// One PC: a place among its streams, then one of its connections. A
/// connection that does not say `A` at once is dead: the next one is
/// tried, so a PC that just woke or changed its Wi-Fi costs a few seconds,
/// not a 502.
async fn open_on_pc(
    relay: &Relay,
    id: &str,
    secret: &str,
    target: &str,
) -> Result<Opened, Refused> {
    let permit = match relay.stream_permit(id, secret).await {
        Ok(permit) => permit,
        Err(ClaimError::Busy) => {
            return Err(Refused::Status(
                "503 Service Unavailable",
                format!(
                    "PC {id} carries {PC_STREAMS} streams at once, and none ended within {}s",
                    relay.stream_wait.as_secs()
                ),
            ))
        }
        Err(_) => return Err(Refused::Login),
    };
    for _ in 0..ATTEMPTS {
        let (mut link, stats) = match relay.claim(id, secret, CLAIM_WAIT).await {
            Ok(claimed) => claimed,
            Err(ClaimError::Login) => return Err(Refused::Login),
            Err(ClaimError::NotConnected | ClaimError::Busy) => {
                return Err(Refused::Status(
                    "503 Service Unavailable",
                    format!("PC {id} is not connected now"),
                ))
            }
        };
        if ask_pc(&mut link, target).await {
            return Ok((id.to_string(), permit, link, stats));
        }
        relay.failed(id);
    }
    Err(Refused::Status(
        "502 Bad Gateway",
        format!("PC {id}: {ATTEMPTS} of its connections did not answer"),
    ))
}

/// Several PCs: the first that is connected with a place free now. One
/// whose connection does not answer is left out of this stream, and of
/// the next ones until it is heard from again (`Relay::failed`): when a
/// home's internet falls, its streams go out through the next PC within
/// `ACK_TIMEOUT`.
async fn open_in_group(
    relay: &Relay,
    names: &[&str],
    secret: &str,
    target: &str,
) -> Result<Opened, Refused> {
    let deadline = tokio::time::Instant::now() + relay.stream_wait;
    let mut skip: Vec<String> = Vec::new();
    loop {
        let name = match relay.pick(names, secret, &skip, deadline).await {
            Ok(name) => name,
            Err(ClaimError::Login) => return Err(Refused::Login),
            Err(_) if skip.is_empty() => {
                return Err(Refused::Status(
                    "503 Service Unavailable",
                    format!(
                        "no PC of {} is connected with a place free now",
                        names.join("+")
                    ),
                ))
            }
            Err(_) => {
                return Err(Refused::Status(
                    "502 Bad Gateway",
                    format!(
                        "{} did not answer, and no other PC of {} is connected with a place free",
                        skip.join(", "),
                        names.join("+")
                    ),
                ))
            }
        };
        // Another stream took the last place in between: choose again.
        let Some(permit) = relay.try_permit(&name) else {
            tokio::time::sleep(GROUP_RETRY).await;
            continue;
        };
        // Its connections are all taken by a burst: it dials the next in
        // about a round trip. None by then, the next PC.
        match relay.claim(&name, secret, ACK_TIMEOUT).await {
            Ok((mut link, stats)) => {
                if ask_pc(&mut link, target).await {
                    return Ok((name, permit, link, stats));
                }
                relay.failed(&name);
            }
            Err(ClaimError::Login) => return Err(Refused::Login),
            Err(_) => {}
        }
        skip.push(name);
    }
}

async fn proxy(
    relay: Arc<Relay>,
    stream: crate::tls::Stream,
    peer: IpAddr,
    preset: Option<(String, String)>,
    secure: bool,
) {
    let mut client = BufReader::new(stream);
    let lines = match tokio::time::timeout(REPLY_TIMEOUT, read_head(&mut client)).await {
        Ok(Ok(lines)) => lines,
        _ => return,
    };
    let request = match parse_head(&lines) {
        Ok(request) => request,
        Err(why) => return answer(&mut client, "400 Bad Request", "", why).await,
    };
    // A port of --open needs no login: never for a public address.
    if preset.is_some() && crate::internet::is_public(peer) {
        return answer(
            &mut client,
            "403 Forbidden",
            "",
            "a port with no login answers private addresses only",
        )
        .await;
    }
    if !relay.admits(peer) {
        return answer(
            &mut client,
            "403 Forbidden",
            "",
            "this address may not use the relay's proxy: the operator adds it with --proxy-from (SHUTUP_AND_RUN_RELAY_PROXY_FROM)",
        )
        .await;
    }
    if let Some(admin) = request.admin {
        // With a certificate, the operator's token never crosses in the
        // clear: not on an --open port either.
        if relay.tls.is_some() && !secure {
            return answer(
                &mut client,
                "403 Forbidden",
                "",
                "the operator's routes answer over TLS only, on the proxy's port or the PCs'",
            )
            .await;
        }
        return answer_admin(&relay, &mut client, request.bearer, admin).await;
    }
    let Some((id, secret)) = preset.or(request.login.clone()) else {
        return answer(
            &mut client,
            "407 Proxy Authentication Required",
            "Proxy-Authenticate: Basic realm=\"shutup-and-run\"\r\n",
            "user: the PC's id; password: its secret",
        )
        .await;
    };
    let Some(names) = members(&id) else {
        if let Some(line) = relay.wrong_login(peer) {
            println!("{line}");
        }
        return answer(
            &mut client,
            "407 Proxy Authentication Required",
            "Proxy-Authenticate: Basic realm=\"shutup-and-run\"\r\n",
            "no PC with that id and password",
        )
        .await;
    };
    if request.status {
        let state = if names.len() > 1 {
            relay.group_status(&names, &secret)
        } else {
            relay.status(&id, &secret)
        };
        return match state {
            Some(state) => answer_json(&mut client, &state).await,
            None => {
                if let Some(line) = relay.wrong_login(peer) {
                    println!("{line}");
                }
                answer(
                    &mut client,
                    "401 Unauthorized",
                    "WWW-Authenticate: Basic realm=\"shutup-and-run\"\r\n",
                    "no PC with that id and password",
                )
                .await
            }
        };
    }
    if names.iter().all(|name| relay.is_suspended(name)) {
        return answer(
            &mut client,
            "403 Forbidden",
            "",
            &format!("PC {id} is suspended by the operator"),
        )
        .await;
    }
    let opened = if names.len() > 1 {
        open_in_group(&relay, &names, &secret, &request.target).await
    } else {
        open_on_pc(&relay, &id, &secret, &request.target).await
    };
    let (id, _permit, mut link, stats) = match opened {
        Ok(opened) => opened,
        Err(Refused::Login) => {
            if let Some(line) = relay.wrong_login(peer) {
                println!("{line}");
            }
            return answer(
                &mut client,
                "407 Proxy Authentication Required",
                "Proxy-Authenticate: Basic realm=\"shutup-and-run\"\r\n",
                "no PC with that id and password",
            )
            .await;
        }
        Err(Refused::Status(status, why)) => return answer(&mut client, status, "", &why).await,
    };
    let reply = match tokio::time::timeout(DIAL_REPLY, next_line(&mut link)).await {
        Ok(Ok(line)) => line,
        _ => "NO the PC did not answer".to_string(),
    };
    if reply != "OK" {
        let why = reply.strip_prefix("NO ").unwrap_or(&reply);
        return answer(
            &mut client,
            "502 Bad Gateway",
            "",
            &format!("PC {id}: {why}"),
        )
        .await;
    }
    let sent = if request.connect {
        client
            .write_all(b"HTTP/1.1 200 Connection established\r\n\r\n")
            .await
    } else {
        link.write_all(&request.head).await
    };
    if sent.is_err() {
        return;
    }
    stats.open.fetch_add(1, Ordering::Relaxed);
    stats.user(peer, true);
    let port = request
        .target
        .rsplit_once(':')
        .and_then(|(_, port)| port.parse().ok())
        .unwrap_or(0);
    for line in stats.note(&id, peer, port, relay.now_ms()) {
        println!("{line}");
    }
    // A reset at the end is how many sites close; the bytes still count.
    let (up, down) = splice(&mut client, &mut link, STREAM_IDLE).await;
    stats.user(peer, false);
    stats.open.fetch_sub(1, Ordering::Relaxed);
    stats.sent.fetch_add(up, Ordering::Relaxed);
    stats.received.fetch_add(down, Ordering::Relaxed);
    println!("relay: {id} {} sent {up} received {down}", request.target);
}

// ---------------------------------------------------------------------------
// Servers (0.2.50)

/// The methods of the API a server is asked with through `/s/ID/`, and of
/// the operator's routes.
fn is_http(line: &str) -> bool {
    [
        "GET ", "POST ", "DELETE ", "PUT ", "PATCH ", "HEAD ", "OPTIONS ",
    ]
    .iter()
    .any(|method| line.starts_with(method))
}

/// `METHOD /s/ID/rest VERSION`: the server's id and the path it is asked
/// for (`/` when there is none), or `None` for another route.
fn server_path(first: &str) -> Option<(&str, String)> {
    let mut parts = first.split(' ');
    let (_, uri) = (parts.next()?, parts.next()?);
    let rest = uri.strip_prefix("/s/")?;
    let (id, path) = match rest.find(['/', '?']) {
        Some(i) => (&rest[..i], &rest[i..]),
        None => (rest, ""),
    };
    let path = match path.strip_prefix('?') {
        Some(query) => format!("/?{query}"),
        None if path.is_empty() => "/".to_string(),
        None => path.to_string(),
    };
    valid_word(id, 1..=64).then_some((id, path))
}

/// The request's head as the server gets it: its own path, the address
/// the relay saw as `X-Forwarded-For` (whatever the client said there is
/// dropped), and one request per connection, or the upgrade it asked for
/// (a job's screen is a WebSocket).
fn server_head(lines: &[String], from: IpAddr) -> Result<(String, Vec<u8>), &'static str> {
    let (id, path) = server_path(&lines[0]).ok_or("bad request line")?;
    let mut parts = lines[0].split(' ');
    let method = parts.next().unwrap_or_default();
    let version = parts.nth(1).ok_or("bad request line")?;
    if !matches!(version, "HTTP/1.1" | "HTTP/1.0") || parts.next().is_some() {
        return Err("bad request line");
    }
    let mut head = format!("{method} {path} {version}\r\n");
    let mut upgrade = false;
    for line in &lines[1..] {
        let Some((name, _)) = line.split_once(':') else {
            return Err("bad header");
        };
        match name.trim().to_ascii_lowercase().as_str() {
            "connection"
            | "keep-alive"
            | "proxy-connection"
            | "proxy-authorization"
            | "x-forwarded-for"
            | "forwarded" => {}
            other => {
                upgrade |= other == "upgrade";
                head.push_str(line);
                head.push_str("\r\n");
            }
        }
    }
    head.push_str(&format!("X-Forwarded-For: {from}\r\n"));
    head.push_str(if upgrade {
        "Connection: Upgrade\r\n\r\n"
    } else {
        "Connection: close\r\n\r\n"
    });
    Ok((id.to_string(), head.into_bytes()))
}

/// One of the server's connections, told who asks (`H address`), once it
/// said `A`.
async fn open_on_server(
    relay: &Relay,
    id: &str,
    from: IpAddr,
) -> Result<(Link, Arc<Stats>), (&'static str, String)> {
    let secret = {
        let pools = relay.pools.lock().unwrap();
        pools
            .get(id)
            .filter(|pool| pool.server)
            .map(|pool| pool.secret.clone())
    };
    let not_connected = || {
        (
            "503 Service Unavailable",
            format!("server {id} is not connected to this relay now"),
        )
    };
    let secret = secret.ok_or_else(not_connected)?;
    for _ in 0..ATTEMPTS {
        let (mut link, stats) = relay
            .claim(id, &secret, CLAIM_WAIT)
            .await
            .map_err(|_| not_connected())?;
        if ask_line(&mut link, &format!("H {from}\n")).await {
            return Ok((link, stats));
        }
        relay.failed(id);
    }
    Err((
        "502 Bad Gateway",
        format!("server {id}: {ATTEMPTS} of its connections did not answer"),
    ))
}

/// `/s/ID/...` on the PCs' port: the request goes to server `ID`'s API,
/// through a connection the server opened, and its answer back. The relay
/// asks no login of its own: the server's token is the server's to check,
/// and it bans by the address the relay saw. Over TLS only, unless the
/// address is private (a relay `--plain` on the operator's own network).
async fn to_server(relay: &Relay, mut client: Link, lines: &[String], from: IpAddr) {
    if relay.tls.is_none() && crate::internet::is_public(from) {
        return answer(
            &mut client,
            "403 Forbidden",
            "",
            "a server is reached over TLS only: this relay is --plain",
        )
        .await;
    }
    let (id, head) = match server_head(lines, from) {
        Ok(head) => head,
        Err(why) => return answer(&mut client, "400 Bad Request", "", why).await,
    };
    if relay.is_suspended(&id) {
        return answer(
            &mut client,
            "403 Forbidden",
            "",
            &format!("server {id} is suspended by the operator"),
        )
        .await;
    }
    let (mut link, stats) = match open_on_server(relay, &id, from).await {
        Ok(opened) => opened,
        Err((status, why)) => {
            return answer(&mut client, status, "Retry-After: 10\r\n", &why).await
        }
    };
    if link.write_all(&head).await.is_err() {
        return;
    }
    // shortcut: one request per connection (`Connection: close`), so a
    // burst waits a round trip for each next one; multiplex when that shows.
    stats.open.fetch_add(1, Ordering::Relaxed);
    let (up, down) = splice(&mut client, &mut link, STREAM_IDLE).await;
    stats.open.fetch_sub(1, Ordering::Relaxed);
    stats.sent.fetch_add(up, Ordering::Relaxed);
    stats.received.fetch_add(down, Ordering::Relaxed);
}

/// The next line from a PC that is not a ping.
async fn next_line(link: &mut Link) -> Result<String, String> {
    loop {
        let line = read_line(link).await?;
        if line != "P" {
            return Ok(line);
        }
    }
}

// ---------------------------------------------------------------------------
// CLI

/// The relay's token from the environment, when there is no --token-file:
/// the one line of a `docker run` or a compose file.
pub const TOKEN_ENV: &str = "SHUTUP_AND_RUN_RELAY_TOKEN";
/// `--proxy-from` from the environment, for a compose file.
pub const PROXY_FROM_ENV: &str = "SHUTUP_AND_RUN_RELAY_PROXY_FROM";
/// `--public` from the environment: `1` takes PCs without the token.
pub const PUBLIC_ENV: &str = "SHUTUP_AND_RUN_RELAY_PUBLIC";
/// `--admin-token-file` from the environment: the operator's token.
pub const ADMIN_TOKEN_ENV: &str = "SHUTUP_AND_RUN_RELAY_ADMIN_TOKEN";
/// `--tls-cert` and `--tls-key` from the environment.
pub const TLS_CERT_ENV: &str = "SHUTUP_AND_RUN_RELAY_TLS_CERT";
pub const TLS_KEY_ENV: &str = "SHUTUP_AND_RUN_RELAY_TLS_KEY";
/// `--plain` from the environment: `1` runs without TLS.
pub const PLAIN_ENV: &str = "SHUTUP_AND_RUN_RELAY_PLAIN";

pub fn usage() -> &'static str {
    "\
shutup-and-run relay (--tls-cert PATH --tls-key PATH | --plain)
        [--agents 0.0.0.0:7000] [--proxy 127.0.0.1:8080] [--open PORT=ID:SECRET,...]
        [--token-file PATH] [--admin-token-file PATH]
        [--proxy-from any|ADDRESS[/BITS],...] [--public]
    the operator's side of `internet on`: PCs dial in on --agents; containers
    use --proxy as an HTTP proxy with user = the PC's id, password = its
    secret; user = vm1+vm2+phone (PCs that share one password) takes, for
    each new stream, the first of them that is connected. --open adds a port with no login that always goes out through
    one PC (for Chrome, which takes no proxy login), on the address of
    --proxy. The proxy listens on loopback unless told otherwise: put it on
    a network only your containers reach. It answers only private addresses
    (your containers, Docker's bridges, a VPN) and those of --proxy-from (or
    SHUTUP_AND_RUN_RELAY_PROXY_FROM): the public addresses of your own
    servers elsewhere, or `any` for a container anywhere, where the PC's
    password alone guards it. --public (or SHUTUP_AND_RUN_RELAY_PUBLIC=1):
    a PC may join without the token, from a public invitation; GET /pcs
    marks it public, and nobody uses it until the operator takes its
    password (GET /pcs/ID/secret). POST /pcs/ID/suspend and /resume, with
    the token, stop and allow streams through a PC. --token-file: a PC connects only
    with the token in that file (`internet on --token`); without it, the
    same from the environment variable SHUTUP_AND_RUN_RELAY_TOKEN. `GET /status` on
    the proxy port, with a PC's login, says whether it is connected; `GET /pcs`
    with `Authorization: Bearer <the token>` lists every PC, on the proxy
    port and on --agents (for the owner's monitor).
    --tls-cert and --tls-key (PEM, such as Let's Encrypt's fullchain.pem and
    privkey.pem; or SHUTUP_AND_RUN_RELAY_TLS_CERT and _KEY): TLS on --agents
    and --proxy, read again when the files change; PCs join with sars://.
    With TLS, the PCs' token and the operator's (--admin-token-file or
    SHUTUP_AND_RUN_RELAY_ADMIN_TOKEN, for /pcs and below) are both needed,
    and differ. --plain (or SHUTUP_AND_RUN_RELAY_PLAIN=1): no TLS, for a
    private network or a test; one of the two is required.
    Servers (a worker with `reach`, 0.2.50) dial --agents too, with the
    servers' token the monitor makes from the operator's; their API answers
    on --agents at /s/ID/..., with their own token (docs/SERVER.md).
    docs/INTERNET.md."
}

/// `8101=pc-natal:SECRET`, or `8101=vm1+vm2:SECRET` for the first of them
/// that is connected.
fn parse_open(text: &str) -> Result<(u16, String, String), String> {
    let (port, login) = text.split_once('=').ok_or("PORT=ID:SECRET")?;
    let (id, secret) = login.split_once(':').ok_or("PORT=ID:SECRET")?;
    let port: u16 = port.parse().map_err(|_| format!("{port} is not a port"))?;
    if members(id).is_none() || !valid_word(secret, 16..=128) {
        return Err(format!("{port}: not a PC's id and secret"));
    }
    Ok((port, id.to_string(), secret.to_string()))
}

pub async fn cli(args: &[String]) -> ExitCode {
    if args.iter().any(|a| a == "-h" || a == "--help") {
        println!("{}", usage());
        return ExitCode::SUCCESS;
    }
    match run(args).await {
        Ok(()) => ExitCode::SUCCESS,
        Err(e) => {
            eprintln!("shutup-and-run relay: {e}");
            eprintln!("{}", usage());
            ExitCode::from(2)
        }
    }
}

/// A token from `flag`'s file or, without the flag, from `env`, with
/// where it came from. The message never repeats it.
fn read_token(
    flags: &crate::wsl::Flags,
    flag: &str,
    env: &str,
) -> Result<(Option<String>, String), String> {
    let (token, from) = match flags.get(flag) {
        Some(path) => {
            let text = std::fs::read_to_string(path).map_err(|e| format!("{flag} {path}: {e}"))?;
            (Some(text.trim().to_string()), format!("{flag} {path}"))
        }
        None => (
            std::env::var(env)
                .ok()
                .map(|t| t.trim().to_string())
                .filter(|t| !t.is_empty()),
            env.to_string(),
        ),
    };
    if token.as_deref().is_some_and(|t| !valid_word(t, 8..=256)) {
        return Err(format!("{from}: 8 to 256 letters, digits, '-', '_' or '.'"));
    }
    Ok((token, from))
}

fn yes(env: &str) -> bool {
    std::env::var(env).is_ok_and(|v| matches!(v.trim(), "1" | "true" | "yes"))
}

/// The certificate, or `None` for `--plain`: one of the two, said.
fn tls_choice(flags: &crate::wsl::Flags) -> Result<Option<Arc<crate::tls::Server>>, String> {
    let from = |flag: &str, env: &str| {
        flags
            .get(flag)
            .map(str::to_string)
            .or_else(|| std::env::var(env).ok().filter(|v| !v.trim().is_empty()))
    };
    let cert = from("--tls-cert", TLS_CERT_ENV);
    let key = from("--tls-key", TLS_KEY_ENV);
    let plain = flags.has("--plain") || yes(PLAIN_ENV);
    match (cert, key, plain) {
        (Some(_), Some(_), true) => Err("--plain or a certificate, not both".to_string()),
        (Some(cert), Some(key), false) => {
            crate::tls::Server::open(std::path::Path::new(&cert), std::path::Path::new(&key))
                .map(Some)
                .map_err(|e| format!("TLS: {e}"))
        }
        (None, None, true) => Ok(None),
        (None, None, false) => Err(format!(
            "no certificate: --tls-cert and --tls-key ({TLS_CERT_ENV}, {TLS_KEY_ENV}), or --plain ({PLAIN_ENV}=1) on a private network or for a test"
        )),
        _ => Err("--tls-cert and --tls-key go together".to_string()),
    }
}

async fn run(args: &[String]) -> Result<(), String> {
    let flags = crate::wsl::parse_flags(
        args,
        &[
            "--agents",
            "--proxy",
            "--open",
            "--token-file",
            "--admin-token-file",
            "--proxy-from",
            "--tls-cert",
            "--tls-key",
        ],
        &["--public", "--plain"],
    )
    .map_err(|e| e.0)?;
    // From a file or the environment, so it is not on the command line for
    // `ps` to show.
    let (token, _) = read_token(&flags, "--token-file", TOKEN_ENV)?;
    let (admin_token, admin_from) = read_token(&flags, "--admin-token-file", ADMIN_TOKEN_ENV)?;
    if admin_token.is_some() && admin_token == token {
        return Err(format!(
            "{admin_from}: the operator's token must differ from the PCs' one"
        ));
    }
    let tls = tls_choice(&flags)?;
    if tls.is_some() && (token.is_none() || admin_token.is_none()) {
        return Err(format!(
            "with TLS the relay needs two tokens: the PCs' ({TOKEN_ENV} or --token-file) and the operator's ({ADMIN_TOKEN_ENV} or --admin-token-file), different"
        ));
    }
    let agents_addr = flags.get("--agents").unwrap_or("0.0.0.0:7000");
    let proxy_addr: SocketAddr = flags
        .get("--proxy")
        .unwrap_or("127.0.0.1:8080")
        .parse()
        .map_err(|e| format!("--proxy: {e}"))?;
    let mut open = Vec::new();
    for item in flags
        .get("--open")
        .unwrap_or("")
        .split(',')
        .filter(|s| !s.is_empty())
    {
        open.push(parse_open(item).map_err(|e| format!("--open: {e}"))?);
    }
    let proxy_from = match flags.get("--proxy-from") {
        Some(text) => parse_proxy_from(text).map_err(|e| format!("--proxy-from {e}"))?,
        None => parse_proxy_from(&std::env::var(PROXY_FROM_ENV).unwrap_or_default())
            .map_err(|e| format!("{PROXY_FROM_ENV}: {e}"))?,
    };
    let agents = TcpListener::bind(agents_addr)
        .await
        .map_err(|e| format!("{agents_addr}: {e}"))?;
    let proxy = TcpListener::bind(proxy_addr)
        .await
        .map_err(|e| format!("{proxy_addr}: {e}"))?;
    raise_open_files(16_384);
    let public = flags.has("--public") || yes(PUBLIC_ENV);
    if public && token.is_none() && admin_token.is_none() {
        return Err(format!(
            "--public needs a token ({TOKEN_ENV} or --token-file): it is what the operator's list and approvals ask"
        ));
    }
    let from_text = match proxy_from.len() {
        0 => "private addresses only".to_string(),
        _ if proxy_from.iter().any(|net| net.bits == 0) => {
            "any address, with a PC's password".to_string()
        }
        n => format!("private addresses and {n} of --proxy-from"),
    };
    let secure = match &tls {
        Some(server) => format!(
            "TLS, certificate sha256 {}, expires {}",
            server.fingerprint(),
            crate::status::unix_to_iso(server.not_after())
        ),
        None => "PLAIN: no TLS, for a private network or a test".to_string(),
    };
    let relay = Relay::secured(
        Relay::serving(proxy_addr.port(), token.clone(), proxy_from, public),
        admin_token,
        tls.clone(),
    );
    println!(
        "relay {}: PCs on {agents_addr}{}, proxy on {proxy_addr} ({from_text}); {secure}",
        env!("CARGO_PKG_VERSION"),
        match (token.is_some(), public) {
            (true, true) => " with a token, or from the public invitation",
            (true, false) => " with a token",
            (false, true) => " from the public invitation",
            _ => ", any PC",
        }
    );
    crate::alive::guard(|text| eprintln!("relay: {text}"));
    tokio::spawn(summaries(relay.clone()));
    if let Some(server) = tls {
        crate::alive::keep("certificate", move || crate::tls::reloading(server.clone()));
    }
    for (port, id, secret) in open {
        let addr = SocketAddr::new(proxy_addr.ip(), port);
        let listener = TcpListener::bind(addr)
            .await
            .map_err(|e| format!("{addr}: {e}"))?;
        println!("relay: {addr} goes out through PC {id}, with no login");
        tokio::spawn(accept_proxy(relay.clone(), listener, Some((id, secret))));
    }
    tokio::spawn(accept_agents(relay.clone(), agents));
    accept_proxy(relay, proxy, None).await;
    Ok(())
}

#[cfg(test)]
mod tests {
    use super::*;
    use crate::internet::{spawn_links, Opts, Settings, Shared};
    use tokio::io::AsyncReadExt;
    use tokio::sync::watch;

    const SECRET: &str = "0123456789abcdef0123456789abcdef";
    const OTHER_SECRET: &str = "abcdef0123456789abcdef0123456789";

    fn settings(relay: SocketAddr) -> Settings {
        Settings {
            enabled: true,
            relay: relay.to_string(),
            id: "pc-test".to_string(),
            secret: SECRET.to_string(),
            lend_hours: None,
            metered: false,
            lend_on_presenting: false,
            mobile_data: false,
            max_day_bytes: None,
            relay_token: None,
            relay_tls: false,
            relay_pin: None,
            consent_at: "2026-01-01T00:00:00Z".to_string(),
            paused_until: None,
            at_boot: false,
        }
    }

    fn test_opts() -> Opts {
        Opts {
            private_ok: true,
            ping: Duration::from_millis(200),
            silent: Duration::from_millis(700),
        }
    }

    /// A site that answers every request with `hello` and closes.
    async fn site() -> SocketAddr {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut buf = [0u8; 4096];
                    let _ = s.read(&mut buf).await;
                    let _ = s
                        .write_all(b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello")
                        .await;
                });
            }
        });
        addr
    }

    async fn relay_on(agents: TcpListener) -> SocketAddr {
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = proxy.local_addr().unwrap();
        let relay = Relay::new(addr.port(), None);
        tokio::spawn(accept_agents(relay.clone(), agents));
        tokio::spawn(accept_proxy(relay, proxy, None));
        addr
    }

    async fn ask(proxy: SocketAddr, request: String) -> String {
        let mut s = TcpStream::connect(proxy).await.unwrap();
        s.write_all(request.as_bytes()).await.unwrap();
        let mut out = String::new();
        let _ = tokio::time::timeout(Duration::from_secs(10), s.read_to_string(&mut out)).await;
        out
    }

    fn login(id: &str, secret: &str) -> String {
        base64::engine::general_purpose::STANDARD.encode(format!("{id}:{secret}"))
    }

    async fn wait_idle(shared: &Shared) {
        for _ in 0..100 {
            if shared.idle() > 0 {
                return;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        panic!("the PC never connected");
    }

    #[tokio::test]
    async fn a_container_reaches_a_site_through_the_pc_and_the_bytes_are_counted() {
        let site = site().await;
        let agents = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let agents_addr = agents.local_addr().unwrap();
        let proxy = relay_on(agents).await;
        let (_s_tx, s_rx) = watch::channel(settings(agents_addr));
        let (_h_tx, h_rx) = watch::channel(None);
        let shared = Arc::new(Shared::default());
        spawn_links(s_rx, h_rx, shared.clone(), test_opts());
        wait_idle(&shared).await;

        // HTTPS-style: CONNECT, then the bytes of the site.
        let auth = login("pc-test", SECRET);
        let mut s = TcpStream::connect(proxy).await.unwrap();
        s.write_all(format!("CONNECT {site} HTTP/1.1\r\nHost: {site}\r\nProxy-Authorization: Basic {auth}\r\n\r\n").as_bytes())
            .await
            .unwrap();
        let mut reader = BufReader::new(s);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        assert!(line.starts_with("HTTP/1.1 200"), "{line}");
        line.clear();
        reader.read_line(&mut line).await.unwrap();
        reader
            .get_mut()
            .write_all(b"GET / HTTP/1.1\r\nHost: x\r\n\r\n")
            .await
            .unwrap();
        let mut out = String::new();
        reader.read_to_string(&mut out).await.unwrap();
        assert!(out.ends_with("hello"), "{out}");

        // Plain http://, rewritten for the site.
        let out = ask(proxy, format!("GET http://{site}/x HTTP/1.1\r\nHost: {site}\r\nProxy-Authorization: Basic {auth}\r\n\r\n")).await;
        assert!(out.ends_with("hello"), "{out}");

        let (received, sent) = shared.bytes();
        assert!(received >= 2 * 60 && sent > 40, "{received} {sent}");

        // No login, a wrong one, a PC that is not there.
        let out = ask(proxy, format!("CONNECT {site} HTTP/1.1\r\n\r\n")).await;
        assert!(out.starts_with("HTTP/1.1 407"), "{out}");
        let wrong = login("pc-test", "ffffffffffffffffffffffffffffffff");
        let out = ask(
            proxy,
            format!("CONNECT {site} HTTP/1.1\r\nProxy-Authorization: Basic {wrong}\r\n\r\n"),
        )
        .await;
        assert!(out.starts_with("HTTP/1.1 407"), "{out}");
    }

    #[tokio::test]
    async fn the_pc_refuses_its_own_network() {
        let site = site().await;
        let agents = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let agents_addr = agents.local_addr().unwrap();
        let proxy = relay_on(agents).await;
        let (_s_tx, s_rx) = watch::channel(settings(agents_addr));
        let (_h_tx, h_rx) = watch::channel(None);
        let shared = Arc::new(Shared::default());
        spawn_links(
            s_rx,
            h_rx,
            shared.clone(),
            Opts {
                private_ok: false,
                ..test_opts()
            },
        );
        wait_idle(&shared).await;
        let auth = login("pc-test", SECRET);
        let out = ask(
            proxy,
            format!("CONNECT {site} HTTP/1.1\r\nProxy-Authorization: Basic {auth}\r\n\r\n"),
        )
        .await;
        assert!(out.starts_with("HTTP/1.1 502"), "{out}");
        assert!(out.contains("own network"), "{out}");
    }

    /// A PC that waits closes its idle connections and keeps one that says
    /// why: the operator's list shows it waiting, with its version, and no
    /// container gets it. When the wait ends it is connected again.
    #[tokio::test]
    async fn a_waiting_pc_says_why_and_comes_back() {
        let agents = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let agents_addr = agents.local_addr().unwrap();
        let relay = Relay::new(1, None);
        tokio::spawn(accept_agents(relay.clone(), agents));
        let (_s_tx, s_rx) = watch::channel(settings(agents_addr));
        let (h_tx, h_rx) = watch::channel(None);
        let shared = Arc::new(Shared::default());
        spawn_links(s_rx, h_rx, shared.clone(), test_opts());
        wait_idle(&shared).await;
        let pc = |relay: &Relay| relay.pcs()["pcs"][0].clone();
        assert_eq!(pc(&relay)["version"], env!("CARGO_PKG_VERSION"));
        assert_eq!(pc(&relay)["waiting"], serde_json::Value::Null);
        h_tx.send_replace(Some(crate::lending::Hold {
            code: crate::internet::PAUSED.to_string(),
            detail: "paused".to_string(),
            resumes_at: Some(crate::status::now_unix() + 3600),
        }));
        let mut seen = serde_json::Value::Null;
        for _ in 0..60 {
            seen = pc(&relay);
            if seen["waiting"]["code"] == crate::internet::PAUSED {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(seen["waiting"]["code"], crate::internet::PAUSED, "{seen}");
        assert_eq!(seen["connected"], false, "{seen}");
        assert_eq!(seen["idle"], 0, "the waiting connection is never claimed");
        let left = seen["waiting"]["resumes_secs"].as_u64().unwrap();
        assert!((3590..=3600).contains(&left), "{seen}");
        assert_eq!(shared.idle(), 0);
        // Still said after several pings.
        tokio::time::sleep(Duration::from_millis(800)).await;
        assert_eq!(pc(&relay)["waiting"]["code"], crate::internet::PAUSED);
        let mut last = HashMap::new();
        let lines = relay.summary(&mut last);
        assert!(
            !lines.iter().any(|l| l.contains("disconnected")),
            "{lines:?}"
        );

        h_tx.send_replace(None);
        wait_idle(&shared).await;
        for _ in 0..40 {
            if pc(&relay)["connected"] == true {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(pc(&relay)["connected"], true);
        assert_eq!(pc(&relay)["waiting"], serde_json::Value::Null);
    }

    /// A relay older than 0.2.43 refuses the word after the token: the PC
    /// greets it without the word from then on, and connects.
    #[tokio::test]
    async fn a_relay_older_than_the_pc_still_takes_it() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let plain = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = plain.clone();
        tokio::spawn(async move {
            let mut kept = Vec::new();
            loop {
                let (s, _) = listener.accept().await.unwrap();
                let mut link = BufReader::new(s);
                let Ok(hello) = read_line(&mut link).await else {
                    continue;
                };
                // 0.2.42's greeting: three or four words.
                if hello.split(' ').count() > 4 {
                    let _ = link.write_all(b"NO not a shutup-and-run PC\n").await;
                    continue;
                }
                count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                let _ = link.write_all(b"OK 8080\n").await;
                kept.push(link);
            }
        });
        let mut with_token = settings(addr);
        with_token.relay_token = Some("relay-token-0123".to_string());
        let (_s_tx, s_rx) = watch::channel(with_token);
        let (_h_tx, h_rx) = watch::channel(None);
        let shared = Arc::new(Shared::default());
        spawn_links(s_rx, h_rx, shared.clone(), test_opts());
        wait_idle(&shared).await;
        assert!(plain.load(std::sync::atomic::Ordering::SeqCst) > 0);
    }

    #[tokio::test]
    async fn a_pc_from_the_public_invitation_is_approved_flagged_suspended_and_resumed() {
        let token = "relay-test-token-0123";
        // The greeting: no token joins a --public relay, marked public; a
        // wrong token never does.
        let hello = format!("SAR2 pc-x {SECRET}");
        assert!(
            joining(&format!("{hello} v=0.2.44"), Some(token), true)
                .unwrap()
                .3
        );
        assert!(joining(&hello, Some(token), true).unwrap().3);
        assert!(joining(&hello, Some(token), false).is_err());
        assert!(joining(&format!("{hello} wrong-token-0123"), Some(token), true).is_err());
        assert!(
            !joining(&format!("{hello} {token} v=0.2.44"), Some(token), true)
                .unwrap()
                .3
        );

        let agents = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let agents_addr = agents.local_addr().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = listener.local_addr().unwrap();
        let relay = Relay::serving(
            proxy.port(),
            Some(token.to_string()),
            parse_proxy_from("any").unwrap(),
            true,
        );
        tokio::spawn(accept_agents(relay.clone(), agents));
        tokio::spawn(accept_proxy(relay.clone(), listener, None));
        // A PC with no token: the public invitation.
        let (_s_tx, s_rx) = watch::channel(settings(agents_addr));
        let (_h_tx, h_rx) = watch::channel(None);
        let shared = Arc::new(Shared::default());
        spawn_links(s_rx, h_rx, shared.clone(), test_opts());
        wait_idle(&shared).await;

        let admin = |method: &str, path: &str| {
            format!("{method} {path} HTTP/1.1\r\nAuthorization: Bearer {token}\r\n\r\n")
        };
        let body = |out: &str| -> serde_json::Value {
            serde_json::from_str(out.split("\r\n\r\n").nth(1).unwrap()).unwrap()
        };
        let out = ask(agents_addr, admin("GET", "/pcs")).await;
        let pcs = body(&out);
        assert_eq!(pcs["pcs"][0]["public"], true, "{out}");
        assert_eq!(pcs["pcs"][0]["suspended"], false);
        assert!(!out.contains(SECRET), "the list never has a password");
        // Approve: the operator takes its password, with the token only.
        let out = ask(agents_addr, admin("GET", "/pcs/pc-test/secret")).await;
        assert_eq!(body(&out)["secret"], SECRET, "{out}");
        let out = ask(
            agents_addr,
            "GET /pcs/pc-test/secret HTTP/1.1\r\n\r\n".to_string(),
        )
        .await;
        assert!(out.starts_with("HTTP/1.1 401"), "{out}");
        let out = ask(agents_addr, admin("GET", "/pcs/nobody/secret")).await;
        assert!(out.starts_with("HTTP/1.1 404"), "{out}");

        // A stream to a port that is not 80 or 443 raises a flag.
        let site = site().await;
        let auth = login("pc-test", SECRET);
        let connect =
            format!("CONNECT {site} HTTP/1.1\r\nProxy-Authorization: Basic {auth}\r\n\r\n");
        let out = ask(proxy, format!("{connect}GET / HTTP/1.1\r\nHost: x\r\n\r\n")).await;
        assert!(out.contains("hello"), "{out}");
        let pcs = body(&ask(proxy, admin("GET", "/pcs")).await);
        assert_eq!(pcs["pcs"][0]["flags"], serde_json::json!(["unusual_ports"]));
        assert_eq!(pcs["pcs"][0]["ports"][site.port().to_string()], 1);
        assert_eq!(pcs["pcs"][0]["users_hour"], 1);

        // Suspended: connected, and no stream; resumed: streams again.
        let out = ask(agents_addr, admin("POST", "/pcs/pc-test/suspend")).await;
        assert!(out.starts_with("HTTP/1.1 200"), "{out}");
        let out = ask(proxy, connect.clone()).await;
        assert!(
            out.starts_with("HTTP/1.1 403") && out.contains("suspended"),
            "{out}"
        );
        let pcs = body(&ask(proxy, admin("GET", "/pcs")).await);
        assert_eq!(pcs["pcs"][0]["suspended"], true);
        assert_eq!(pcs["pcs"][0]["connected"], true);
        ask(proxy, admin("POST", "/pcs/pc-test/resume")).await;
        let out = ask(proxy, format!("{connect}GET / HTTP/1.1\r\nHost: x\r\n\r\n")).await;
        assert!(out.contains("hello"), "{out}");

        // Wrong logins from one address: listed once they reach the limit.
        let wrong = login("pc-test", OTHER_SECRET);
        for _ in 0..WRONG_LOGINS {
            ask(
                proxy,
                format!("CONNECT {site} HTTP/1.1\r\nProxy-Authorization: Basic {wrong}\r\n\r\n"),
            )
            .await;
        }
        let pcs = body(&ask(proxy, admin("GET", "/pcs")).await);
        assert_eq!(pcs["suspects"][0]["from"], "127.0.0.1", "{pcs}");
        assert_eq!(pcs["suspects"][0]["wrong_logins"], WRONG_LOGINS);
    }

    #[test]
    fn many_addresses_on_one_pc_and_mail_ports_are_flags() {
        let stats = Stats::default();
        let mut lines = Vec::new();
        for i in 0..=MANY_USERS {
            let ip: IpAddr = format!("10.0.0.{i}").parse().unwrap();
            lines.extend(stats.note("pc", ip, 443, 1_000));
        }
        assert_eq!(lines.len(), 1, "{lines:?}");
        lines.extend(stats.note("pc", "10.0.0.1".parse().unwrap(), 25, 2_000));
        assert!(lines[1].contains("port 25 (mail)"), "{lines:?}");
        let (flags, ports, users) = stats.flags(2_000);
        assert_eq!(flags, vec!["mail_ports", "many_users"]);
        assert_eq!(ports["25"], 1);
        assert_eq!(users, MANY_USERS + 1);
        // An hour later the addresses are gone; the ports stay.
        let (flags, _, users) = stats.flags(2_000 + HOUR_MS + 1);
        assert_eq!((flags, users), (vec!["mail_ports"], 0));
        assert_eq!(Admin::parse("GET", "/pcs"), Some(Admin::List));
        assert_eq!(
            Admin::parse("POST", "/pcs/vm-1/suspend"),
            Some(Admin::Suspend("vm-1".into()))
        );
        assert_eq!(Admin::parse("GET", "/pcs/vm-1/suspend"), None);
        assert_eq!(Admin::parse("GET", "/pcs/a b/secret"), None);
    }

    #[tokio::test]
    async fn the_proxy_answers_private_addresses_and_those_it_was_given() {
        let ip = |text: &str| text.parse::<IpAddr>().unwrap();
        let from = parse_proxy_from("8.8.8.8, 1.1.1.0/28,2606:4700::/32").unwrap();
        assert_eq!(from.len(), 3);
        let relay = Relay::serving(8080, None, from, false);
        // Containers, Docker's bridges, a VPN: always.
        for private in [
            "127.0.0.1",
            "172.17.0.5",
            "10.8.0.2",
            "192.168.1.9",
            "100.101.102.103",
            "fd7a:115c::1",
            "::ffff:172.18.0.3",
        ] {
            assert!(relay.admits(ip(private)), "{private}");
        }
        assert_eq!(relay.refused_line(), None);
        // The public addresses of --proxy-from, and only those.
        for public in [
            "8.8.8.8",
            "::ffff:8.8.8.8",
            "1.1.1.0",
            "1.1.1.15",
            "2606:4700:1::5",
        ] {
            assert!(relay.admits(ip(public)), "{public}");
        }
        assert!(!relay.admits(ip("8.8.4.4")));
        assert!(!relay.admits(ip("1.1.1.16")));
        assert!(!relay.admits(ip("2a00:1450::1")));
        let line = relay.refused_line().unwrap();
        assert!(
            line.contains("refused 3 connection(s)") && line.contains("2a00:1450::1"),
            "{line}"
        );
        assert_eq!(relay.refused_line(), None);
        // Nothing given: private addresses only.
        assert!(!Relay::new(8080, None).admits(ip("8.8.8.8")));
        assert!(parse_proxy_from("").unwrap().is_empty());
        assert!(parse_proxy_from("0.0.0.0/0").unwrap()[0].contains(ip("1.1.1.1")));
        for bad in ["relay.example.com", "1.2.3.4/33", "1.2.3.4/x", "::1/129"] {
            assert!(parse_proxy_from(bad).is_err(), "{bad}");
        }
    }

    #[test]
    fn what_a_pc_says_of_itself_is_read_after_the_token() {
        let about = Hello {
            version: Some("0.2.43".into()),
            wait: Some(("INTERNET_PAUSED".into(), Some(60))),
            server: false,
        };
        assert_eq!(about.word(), "v=0.2.43,w=INTERNET_PAUSED,r=60");
        let hello = format!("{HELLO} pc-a {SECRET}");
        let token = Some("tok-12345678");
        let (id, _, got) =
            greeting(&format!("{hello} tok-12345678 {}", about.word()), token).unwrap();
        assert_eq!((id.as_str(), &got), ("pc-a", &about));
        let (_, _, got) = greeting(&format!("{hello} v=0.2.43"), None).unwrap();
        assert_eq!(got.version.as_deref(), Some("0.2.43"));
        assert_eq!(got.wait, None);
        // Never the token: a relay with one still asks for it.
        assert!(greeting(&format!("{hello} v=0.2.43"), token).is_err());
        // A later word is let pass; a broken one is not.
        assert!(greeting(&format!("{hello} v=0.2.50,x=1"), None).is_ok());
        assert!(greeting(&format!("{hello} v=0.2.43,r=soon"), None).is_err());
        assert!(greeting(&format!("{hello} v=0 2"), None).is_err());
    }

    /// A relay that greets and then says nothing: what a PC sees after it
    /// slept, or when its network changed under an open connection.
    #[tokio::test]
    async fn a_silent_relay_is_dropped_and_dialed_again() {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let addr = listener.local_addr().unwrap();
        let hellos = Arc::new(std::sync::atomic::AtomicUsize::new(0));
        let count = hellos.clone();
        tokio::spawn(async move {
            let mut kept = Vec::new();
            loop {
                let (s, _) = listener.accept().await.unwrap();
                let mut link = BufReader::new(s);
                if read_line(&mut link).await.is_ok() {
                    count.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                    let _ = link.write_all(b"OK 8080\n").await;
                }
                kept.push(link);
            }
        });
        let (_s_tx, s_rx) = watch::channel(settings(addr));
        let (_h_tx, h_rx) = watch::channel(None);
        let shared = Arc::new(Shared::default());
        spawn_links(s_rx, h_rx, shared.clone(), test_opts());
        tokio::time::sleep(Duration::from_secs(4)).await;
        let n = hellos.load(std::sync::atomic::Ordering::SeqCst);
        assert!(
            n > 4,
            "only {n} connections: the dead ones were not replaced"
        );
    }

    /// The relay goes away and comes back on the same port: the PC is
    /// connected again with nothing done on it. Unix only: Windows may keep
    /// the port a while after the first relay closed its connections.
    #[cfg(unix)]
    #[tokio::test]
    async fn the_pc_connects_again_when_the_relay_comes_back() {
        let site = site().await;
        let agents = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let agents_addr = agents.local_addr().unwrap();
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_addr = proxy.local_addr().unwrap();
        // The first relay on a runtime of its own, so dropping it closes
        // every socket it had.
        let (stop, stopped) = std::sync::mpsc::channel::<()>();
        let agents_std = agents.into_std().unwrap();
        let proxy_std = proxy.into_std().unwrap();
        let first = std::thread::spawn(move || {
            let rt = tokio::runtime::Runtime::new().unwrap();
            rt.block_on(async move {
                let relay = Relay::new(proxy_addr.port(), None);
                tokio::spawn(accept_agents(
                    relay.clone(),
                    TcpListener::from_std(agents_std).unwrap(),
                ));
                tokio::spawn(accept_proxy(
                    relay,
                    TcpListener::from_std(proxy_std).unwrap(),
                    None,
                ));
                tokio::task::spawn_blocking(move || stopped.recv())
                    .await
                    .unwrap()
                    .ok();
            });
            drop(rt);
        });
        let (_s_tx, s_rx) = watch::channel(settings(agents_addr));
        let (_h_tx, h_rx) = watch::channel(None);
        let shared = Arc::new(Shared::default());
        spawn_links(s_rx, h_rx, shared.clone(), test_opts());
        wait_idle(&shared).await;
        stop.send(()).unwrap();
        first.join().unwrap();
        for _ in 0..100 {
            if shared.idle() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert_eq!(shared.idle(), 0, "the PC did not see the relay go");

        let agents = TcpListener::bind(agents_addr).await.unwrap();
        let proxy = TcpListener::bind(proxy_addr).await.unwrap();
        let relay = Relay::new(proxy_addr.port(), None);
        tokio::spawn(accept_agents(relay.clone(), agents));
        tokio::spawn(accept_proxy(relay, proxy, None));
        for _ in 0..300 {
            if shared.idle() > 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        assert!(shared.idle() > 0, "the PC did not connect again");
        let auth = login("pc-test", SECRET);
        let out = ask(proxy_addr, format!("GET http://{site}/ HTTP/1.1\r\nHost: {site}\r\nProxy-Authorization: Basic {auth}\r\n\r\n")).await;
        assert!(out.ends_with("hello"), "{out}");
    }

    #[tokio::test]
    async fn an_id_keeps_its_password_while_its_pc_is_away_a_while() {
        const OTHER: &str = "ffffffffffffffffffffffffffffffff";
        let relay = Relay::with_reserve(8080, None, Duration::from_millis(300));
        let (first, ..) = relay.register("pc-a", SECRET, None).unwrap();
        assert!(
            relay.register("pc-a", OTHER, None).is_err(),
            "taken while connected"
        );
        assert!(relay.register("pc-a", SECRET, None).is_ok());
        assert_eq!(
            relay.claim("pc-a", OTHER, CLAIM_WAIT).await.err(),
            Some(ClaimError::Login)
        );
        assert_eq!(
            relay.claim("pc-b", SECRET, CLAIM_WAIT).await.err(),
            Some(ClaimError::Login)
        );
        // Every connection of pc-a gone: still its id for the reserve.
        drop(first);
        relay
            .pools
            .lock()
            .unwrap()
            .get_mut("pc-a")
            .unwrap()
            .idle
            .clear();
        assert!(
            relay.register("pc-a", OTHER, None).is_err(),
            "taken right after it left"
        );
        tokio::time::sleep(Duration::from_millis(400)).await;
        assert!(
            relay.register("pc-a", OTHER, None).is_ok(),
            "free after the reserve"
        );
    }

    #[test]
    fn a_relay_with_a_token_takes_only_the_pcs_that_send_it() {
        let token = Some("tok-12345678");
        let hello = format!("{HELLO} pc-a {SECRET}");
        assert!(greeting(&hello, None).is_ok());
        assert_eq!(greeting(&hello, token), Err("wrong or missing relay token"));
        assert!(greeting(&format!("{hello} tok-87654321"), token).is_err());
        assert_eq!(
            greeting(&format!("{hello} tok-12345678"), token).unwrap().0,
            "pc-a"
        );
        assert!(greeting(&format!("SAR1 pc-a {SECRET}"), None)
            .unwrap_err()
            .contains("update"));
        assert!(greeting("SAR2 pc a", None).is_err());
    }

    /// A connection the PC no longer answers on (it slept, its Wi-Fi
    /// changed) is skipped for a live one: the request still works.
    #[tokio::test]
    async fn a_dead_connection_is_skipped_for_a_live_one() {
        let site = site().await;
        let agents = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let agents_addr = agents.local_addr().unwrap();
        let proxy = relay_on(agents).await;
        let (_s_tx, s_rx) = watch::channel(settings(agents_addr));
        let (_h_tx, h_rx) = watch::channel(None);
        let shared = Arc::new(Shared::default());
        spawn_links(s_rx, h_rx, shared.clone(), test_opts());
        wait_idle(&shared).await;
        tokio::time::sleep(Duration::from_millis(300)).await;
        // The newest connection, and one that will never say `A`.
        let mut dead = BufReader::new(TcpStream::connect(agents_addr).await.unwrap());
        dead.write_all(format!("{HELLO} pc-test {SECRET}\n").as_bytes())
            .await
            .unwrap();
        assert!(read_line(&mut dead).await.unwrap().starts_with("OK"));
        let auth = login("pc-test", SECRET);
        let began = std::time::Instant::now();
        let out = ask(proxy, format!("GET http://{site}/ HTTP/1.1\r\nHost: {site}\r\nProxy-Authorization: Basic {auth}\r\n\r\n")).await;
        assert!(out.ends_with("hello"), "{out}");
        assert!(began.elapsed() < Duration::from_secs(8));
        let mut line = String::new();
        let _ = dead.read_line(&mut line).await;
        assert!(
            line.starts_with("C "),
            "the dead one was tried first: {line:?}"
        );
    }

    /// A PC carries `PC_STREAMS` at once: one more waits for one to end,
    /// and gets a 503 when none does in time.
    #[tokio::test]
    async fn a_pc_carries_its_streams_at_once_and_the_next_waits() {
        // A site that keeps every connection open until its client leaves.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let site = listener.local_addr().unwrap();
        tokio::spawn(async move {
            loop {
                let (mut s, _) = listener.accept().await.unwrap();
                tokio::spawn(async move {
                    let mut buf = [0u8; 1024];
                    while s.read(&mut buf).await.is_ok_and(|n| n > 0) {}
                });
            }
        });
        let agents = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let agents_addr = agents.local_addr().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = listener.local_addr().unwrap();
        let relay = Relay::with_stream_wait(proxy.port(), Duration::from_millis(800));
        tokio::spawn(accept_agents(relay.clone(), agents));
        tokio::spawn(accept_proxy(relay.clone(), listener, None));
        let (_s_tx, s_rx) = watch::channel(settings(agents_addr));
        let (_h_tx, h_rx) = watch::channel(None);
        let shared = Arc::new(Shared::default());
        spawn_links(s_rx, h_rx, shared.clone(), test_opts());
        wait_idle(&shared).await;

        let auth = login("pc-test", SECRET);
        let connect =
            format!("CONNECT {site} HTTP/1.1\r\nProxy-Authorization: Basic {auth}\r\n\r\n");
        async fn tunnel(proxy: SocketAddr, connect: String) -> (TcpStream, String) {
            let mut s = TcpStream::connect(proxy).await.unwrap();
            s.write_all(connect.as_bytes()).await.unwrap();
            let mut head = [0u8; 12];
            s.read_exact(&mut head).await.unwrap();
            (s, String::from_utf8_lossy(&head).to_string())
        }
        let open = || tunnel(proxy, connect.clone());
        let mut tunnels = Vec::new();
        for _ in 0..PC_STREAMS {
            let (s, head) = open().await;
            assert_eq!(head, "HTTP/1.1 200");
            tunnels.push(s);
        }
        let began = std::time::Instant::now();
        let out = ask(proxy, connect.clone()).await;
        assert!(out.starts_with("HTTP/1.1 503"), "{out}");
        assert!(out.contains("140 streams at once"), "{out}");
        assert!(
            began.elapsed() >= Duration::from_millis(700),
            "it waited first"
        );
        // The operator sees it: every place taken, one refused.
        let state = relay.status("pc-test", SECRET).unwrap();
        assert_eq!(state["streams"], PC_STREAMS);
        assert_eq!(state["busy"], 1);
        assert_eq!(state["busy_secs_ago"], 0);
        let mut last = HashMap::new();
        assert!(
            relay
                .summary(&mut last)
                .iter()
                .any(|line| line.ends_with(", 1 refused at 140 streams")),
            "{last:?}"
        );

        // One ends while the next waits: the next gets through.
        let next = tokio::spawn(open());
        tokio::time::sleep(Duration::from_millis(200)).await;
        drop(tunnels.pop());
        let (_s, head) = next.await.unwrap();
        assert_eq!(head, "HTTP/1.1 200");
    }

    #[tokio::test]
    async fn a_container_asks_the_relay_whether_its_pc_is_connected() {
        let agents = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let agents_addr = agents.local_addr().unwrap();
        let proxy = relay_on(agents).await;
        let (_s_tx, s_rx) = watch::channel(settings(agents_addr));
        let (_h_tx, h_rx) = watch::channel(None);
        let shared = Arc::new(Shared::default());
        spawn_links(s_rx, h_rx, shared.clone(), test_opts());
        wait_idle(&shared).await;
        let auth = login("pc-test", SECRET);
        let out = ask(
            proxy,
            format!("GET /status HTTP/1.1\r\nAuthorization: Basic {auth}\r\n\r\n"),
        )
        .await;
        assert!(out.starts_with("HTTP/1.1 200"), "{out}");
        assert!(out.contains("\"connected\":true"), "{out}");
        let wrong = login("pc-test", "ffffffffffffffffffffffffffffffff");
        let out = ask(
            proxy,
            format!("GET /status HTTP/1.1\r\nAuthorization: Basic {wrong}\r\n\r\n"),
        )
        .await;
        assert!(out.starts_with("HTTP/1.1 401"), "{out}");
    }

    /// A request over TLS to `addr`, trusting `pin`; all it answered.
    async fn tls_ask(addr: SocketAddr, pin: &str, request: String) -> String {
        let tcp = TcpStream::connect(addr).await.unwrap();
        let mut s = crate::tls::connect(tcp, &addr.to_string(), Some(pin))
            .await
            .unwrap();
        s.write_all(request.as_bytes()).await.unwrap();
        let mut out = Vec::new();
        let mut buf = [0u8; 4096];
        while let Ok(Ok(n)) = tokio::time::timeout(Duration::from_secs(10), s.read(&mut buf)).await
        {
            if n == 0 {
                break;
            }
            out.extend_from_slice(&buf[..n]);
        }
        String::from_utf8_lossy(&out).into_owned()
    }

    #[tokio::test]
    async fn over_tls_a_pc_and_a_container_meet_and_nothing_goes_plain() {
        let dir = crate::tls::tests::temp_dir("relay");
        let Some((cert, key)) = crate::tls::tests::make_cert(&dir, "relay", "relay.test", 30)
        else {
            return;
        };
        let server = crate::tls::Server::open(&cert, &key).unwrap();
        let pin = server.fingerprint();
        let (join, admin) = ("join-token-0123", "admin-token-0123");
        let site = site().await;
        let agents = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let agents_addr = agents.local_addr().unwrap();
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = listener.local_addr().unwrap();
        let relay = Relay::secured(
            Relay::serving(proxy.port(), Some(join.to_string()), Vec::new(), false),
            Some(admin.to_string()),
            Some(server),
        );
        tokio::spawn(accept_agents(relay.clone(), agents));
        tokio::spawn(accept_proxy(relay.clone(), listener, None));

        // A PC with the relay's certificate pinned connects.
        let mut pc = settings(agents_addr);
        pc.relay_token = Some(join.to_string());
        pc.relay_tls = true;
        pc.relay_pin = Some(pin.clone());
        let (_s_tx, s_rx) = watch::channel(pc.clone());
        let (_h_tx, h_rx) = watch::channel(None);
        let shared = Arc::new(Shared::default());
        spawn_links(s_rx, h_rx, shared.clone(), test_opts());
        wait_idle(&shared).await;

        // A container goes out through it with CONNECT, over TLS.
        let auth = login("pc-test", SECRET);
        let out = tls_ask(
            proxy,
            &pin,
            format!(
                "CONNECT {site} HTTP/1.1\r\nProxy-Authorization: Basic {auth}\r\n\r\nGET / HTTP/1.1\r\nHost: x\r\n\r\n"
            ),
        )
        .await;
        assert!(
            out.starts_with("HTTP/1.1 200 Connection established"),
            "{out}"
        );
        assert!(out.ends_with("hello"), "{out}");
        // A wrong password is a 407, as without TLS.
        let wrong = login("pc-test", OTHER_SECRET);
        let out = tls_ask(
            proxy,
            &pin,
            format!("CONNECT {site} HTTP/1.1\r\nProxy-Authorization: Basic {wrong}\r\n\r\n"),
        )
        .await;
        assert!(out.starts_with("HTTP/1.1 407"), "{out}");

        // The PCs' token opens nothing of the operator's; the operator's does.
        for addr in [proxy, agents_addr] {
            let out = tls_ask(
                addr,
                &pin,
                format!("GET /pcs HTTP/1.1\r\nAuthorization: Bearer {join}\r\n\r\n"),
            )
            .await;
            assert!(out.starts_with("HTTP/1.1 401"), "{out}");
            let out = tls_ask(
                addr,
                &pin,
                format!("GET /pcs HTTP/1.1\r\nAuthorization: Bearer {admin}\r\n\r\n"),
            )
            .await;
            assert!(out.starts_with("HTTP/1.1 200"), "{out}");
            assert!(out.contains("\"days_left\":"), "{out}");
            assert!(out.contains(&pin), "{out}");
        }
        let out = tls_ask(
            proxy,
            &pin,
            "GET /pcs/pc-test/secret HTTP/1.1\r\nAuthorization: Bearer join-token-0123\r\n\r\n"
                .to_string(),
        )
        .await;
        assert!(out.starts_with("HTTP/1.1 401"), "{out}");
        assert!(!out.contains(SECRET), "{out}");

        // A container in the clear gets no answer in the clear.
        let out = ask(
            proxy,
            format!("CONNECT {site} HTTP/1.1\r\nProxy-Authorization: Basic {auth}\r\n\r\n"),
        )
        .await;
        assert!(!out.contains("HTTP/1.1"), "{out}");

        // A PC in the clear is not taken, and says nothing it could read.
        let mut plain = pc.clone();
        plain.relay_tls = false;
        plain.relay_pin = None;
        plain.id = "pc-plain".to_string();
        let (_p_tx, p_rx) = watch::channel(plain);
        let (_ph_tx, ph_rx) = watch::channel(None);
        let plain_shared = Arc::new(Shared::default());
        spawn_links(p_rx, ph_rx, plain_shared.clone(), test_opts());

        // A PC that pins another certificate, or trusts only the
        // authorities (this one is self-signed), refuses the relay.
        let mut pinned_wrong = pc.clone();
        pinned_wrong.id = "pc-wrong-pin".to_string();
        pinned_wrong.relay_pin = Some(format!("{}{}", "AB:".repeat(31), "CD"));
        let mut roots_only = pc.clone();
        roots_only.id = "pc-roots".to_string();
        roots_only.relay_pin = None;
        let mut refusing = Vec::new();
        for settings in [pinned_wrong, roots_only] {
            let (tx, rx) = watch::channel(settings);
            let (htx, hrx) = watch::channel(None);
            let shared = Arc::new(Shared::default());
            spawn_links(rx, hrx, shared.clone(), test_opts());
            refusing.push((tx, htx, shared));
        }
        tokio::time::sleep(Duration::from_millis(1500)).await;
        assert_eq!(plain_shared.idle(), 0);
        for (_, _, shared) in &refusing {
            assert_eq!(shared.idle(), 0);
            let error = shared
                .last_error
                .lock()
                .unwrap()
                .clone()
                .unwrap_or_default();
            assert!(error.contains(crate::tls::CERTIFICATE_REFUSED), "{error}");
        }
        let list = relay.pcs();
        let ids: Vec<&str> = list["pcs"]
            .as_array()
            .unwrap()
            .iter()
            .filter_map(|pc| pc["id"].as_str())
            .collect();
        assert_eq!(ids, ["pc-test"]);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn the_relay_is_tls_or_plain_by_name_and_tls_takes_two_tokens() {
        let dir = crate::tls::tests::temp_dir("flags");
        let Some((cert, key)) = crate::tls::tests::make_cert(&dir, "relay", "relay.test", 30)
        else {
            return;
        };
        let join = dir.join("join");
        let admin = dir.join("admin");
        std::fs::write(&join, "join-token-0123\n").unwrap();
        std::fs::write(&admin, "admin-token-0123\n").unwrap();
        let (cert, key, join, admin) = (
            format!("--tls-cert={}", cert.display()),
            format!("--tls-key={}", key.display()),
            format!("--token-file={}", join.display()),
            admin.display().to_string(),
        );
        let refused = |args: Vec<&str>, why: &'static str| {
            let args: Vec<String> = ["--agents=127.0.0.1:0", "--proxy=127.0.0.1:0"]
                .into_iter()
                .chain(args)
                .map(str::to_string)
                .collect();
            async move {
                let e = run(&args).await.unwrap_err();
                assert!(e.contains(why), "{args:?}: {e}");
            }
        };
        refused(vec![], "no certificate").await;
        refused(vec![&cert], "go together").await;
        refused(vec![&cert, &key, "--plain"], "not both").await;
        refused(vec![&cert, &key, &join], "two tokens").await;
        let admin_flag = format!("--admin-token-file={admin}");
        let same = format!(
            "--admin-token-file={}",
            join.trim_start_matches("--token-file=")
        );
        refused(vec![&cert, &key, &join, &same], "must differ").await;
        refused(vec!["--plain", &join, &same], "must differ").await;
        let missing = format!("--tls-cert={}", dir.join("none.pem").display());
        refused(vec![&missing, &key, &join, &admin_flag], "TLS:").await;
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn the_operator_lists_the_pcs_with_the_relays_token() {
        let token = "relay-test-token-0123";
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy = listener.local_addr().unwrap();
        let relay = Relay::new(proxy.port(), Some(token.to_string()));
        let (_kept, ..) = relay.register("pc-b", SECRET, None).unwrap();
        let (_away, ..) = relay.register("pc-a", OTHER_SECRET, None).unwrap();
        drop(_away);
        tokio::spawn(accept_proxy(relay, listener, None));

        let out = ask(
            proxy,
            format!("GET /pcs HTTP/1.1\r\nAuthorization: Bearer {token}\r\n\r\n"),
        )
        .await;
        assert!(out.starts_with("HTTP/1.1 200"), "{out}");
        let body: serde_json::Value =
            serde_json::from_str(out.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        let pcs = body["pcs"].as_array().unwrap();
        assert_eq!(pcs[0]["id"], "pc-b", "connected first");
        assert_eq!(pcs[0]["connected"], true);
        assert_eq!(pcs[1]["id"], "pc-a");
        assert_eq!(pcs[1]["connected"], false);
        assert_eq!(pcs[0]["sent_bytes"], 0);
        assert!(
            !out.contains(SECRET) && !out.contains(OTHER_SECRET),
            "{out}"
        );

        let out = ask(
            proxy,
            "GET /pcs HTTP/1.1\r\nAuthorization: Bearer wrong-token-0123\r\n\r\n".to_string(),
        )
        .await;
        assert!(out.starts_with("HTTP/1.1 401"), "{out}");
        let auth = login("pc-b", SECRET);
        let out = ask(
            proxy,
            format!("GET /pcs HTTP/1.1\r\nAuthorization: Basic {auth}\r\n\r\n"),
        )
        .await;
        assert!(
            out.starts_with("HTTP/1.1 401"),
            "a PC's login is not the operator's: {out}"
        );

        // A relay without a token has no list to give.
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let open = listener.local_addr().unwrap();
        tokio::spawn(accept_proxy(Relay::new(open.port(), None), listener, None));
        let out = ask(open, "GET /pcs HTTP/1.1\r\n\r\n".to_string()).await;
        assert!(out.starts_with("HTTP/1.1 404"), "{out}");
    }

    #[test]
    fn a_login_of_several_pcs_takes_the_first_that_is_connected() {
        assert_eq!(members("vm1+vm2+phone"), Some(vec!["vm1", "vm2", "phone"]));
        assert_eq!(members("pc-a"), Some(vec!["pc-a"]));
        for bad in [
            "",
            "vm1+",
            "vm1+vm1",
            "vm 1",
            "a+b+c+d+e+f+g+h+i+j+k+l+m+n+o+p+q",
        ] {
            assert_eq!(members(bad), None, "{bad}");
        }
        let relay = Relay::new(1, None);
        let (a, ..) = relay.register("pc-a", SECRET, None).unwrap();
        let (_b, ..) = relay.register("pc-b", SECRET, None).unwrap();
        let group = ["pc-x", "pc-a", "pc-b"];
        assert_eq!(
            relay.choose(&group, SECRET, &[]),
            Ok(Some("pc-a".to_string()))
        );
        let state = relay.group_status(&group, SECRET).unwrap();
        assert_eq!(state["using"], "pc-a");
        assert_eq!(state["id"], "pc-x+pc-a+pc-b");
        assert_eq!(state["pcs"][0]["connected"], false);
        // pc-a goes away: the next stream takes pc-b.
        drop(a);
        assert_eq!(
            relay.choose(&group, SECRET, &[]),
            Ok(Some("pc-b".to_string()))
        );
        // One wrong password among them is a wrong login, not a skip.
        assert_eq!(
            relay.choose(&group, OTHER_SECRET, &[]),
            Err(ClaimError::Login)
        );
        assert!(relay.group_status(&group, OTHER_SECRET).is_none());
        assert_eq!(
            relay.choose(&["pc-x", "pc-y"], SECRET, &[]),
            Err(ClaimError::Login)
        );
        assert_eq!(
            parse_open("8101=pc-a+pc-b:0123456789abcdef").unwrap().1,
            "pc-a+pc-b"
        );
    }

    #[tokio::test]
    async fn a_stream_goes_out_through_the_next_pc_when_the_first_waits() {
        let site = site().await;
        let agents = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let agents_addr = agents.local_addr().unwrap();
        let proxy = relay_on(agents).await;
        let mut links = Vec::new();
        for id in ["pc-a", "pc-b"] {
            let mut pc = settings(agents_addr);
            pc.id = id.to_string();
            let (s_tx, s_rx) = watch::channel(pc);
            let (h_tx, h_rx) = watch::channel(None);
            let shared = Arc::new(Shared::default());
            spawn_links(s_rx, h_rx, shared.clone(), test_opts());
            wait_idle(&shared).await;
            links.push((s_tx, h_tx, shared));
        }
        let auth = login("pc-a+pc-b", SECRET);
        let request = format!(
            "GET http://{site}/x HTTP/1.1\r\nHost: {site}\r\nProxy-Authorization: Basic {auth}\r\n\r\n"
        );
        let out = ask(proxy, request.clone()).await;
        assert!(out.ends_with("hello"), "{out}");
        assert!(links[0].2.bytes().0 > 0 && links[1].2.bytes().0 == 0);

        // pc-a waits (its hours, its battery): its idle connections close.
        links[0].1.send_replace(Some(crate::lending::Hold {
            code: "METERED_NETWORK".to_string(),
            detail: "metered".to_string(),
            resumes_at: None,
        }));
        for _ in 0..50 {
            if links[0].2.idle() == 0 {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }
        let out = ask(proxy, request).await;
        assert!(out.ends_with("hello"), "{out}");
        assert!(links[1].2.bytes().0 > 0, "pc-b carried it");

        let out = ask(
            proxy,
            format!("GET /status HTTP/1.1\r\nAuthorization: Basic {auth}\r\n\r\n"),
        )
        .await;
        assert!(out.contains("\"using\":\"pc-b\""), "{out}");
    }

    /// A burst takes every idle connection of the first PC: its streams
    /// wait for it to dial the next ones, they do not spill onto the next
    /// PC (another home, another address). One whose connection failed a
    /// claim is left out until it is heard from again.
    #[test]
    fn a_burst_stays_on_the_first_pc_and_a_silent_one_is_left_out() {
        let relay = Relay::new(1, None);
        let (_a, ..) = relay.register("pc-a", SECRET, None).unwrap();
        let (_b, ..) = relay.register("pc-b", SECRET, None).unwrap();
        let group = ["pc-a", "pc-b"];
        // A burst took pc-a's only idle connection a moment ago.
        {
            let now = relay.now_ms().max(1);
            let mut pools = relay.pools.lock().unwrap();
            let pool = pools.get_mut("pc-a").unwrap();
            pool.idle.clear();
            pool.taken = now;
        }
        assert_eq!(
            relay.choose(&group, SECRET, &[]),
            Ok(Some("pc-a".to_string())),
            "refilling, still the first"
        );
        relay.failed("pc-a");
        assert_eq!(
            relay.choose(&group, SECRET, &[]),
            Ok(Some("pc-b".to_string()))
        );
        assert_eq!(
            relay.choose(&group, SECRET, &["pc-b".to_string()]),
            Ok(None)
        );
        // Heard from again: back first.
        let (_a2, ..) = relay.register("pc-a", SECRET, None).unwrap();
        assert_eq!(
            relay.choose(&group, SECRET, &[]),
            Ok(Some("pc-a".to_string()))
        );
    }

    /// The internet of pc-a's home fell: its connections are open on the
    /// relay and say nothing. A stream of `pc-a+pc-b` goes out through
    /// pc-b after one `ACK_TIMEOUT`, and the next ones at once.
    #[tokio::test]
    async fn when_a_homes_internet_falls_the_next_pc_carries_within_seconds() {
        let site = site().await;
        let agents = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let agents_addr = agents.local_addr().unwrap();
        let proxy = relay_on(agents).await;
        let mut silent = BufReader::new(TcpStream::connect(agents_addr).await.unwrap());
        silent
            .write_all(format!("{HELLO} pc-a {SECRET}\n").as_bytes())
            .await
            .unwrap();
        assert!(read_line(&mut silent).await.unwrap().starts_with("OK"));
        let mut pc = settings(agents_addr);
        pc.id = "pc-b".to_string();
        let (_s_tx, s_rx) = watch::channel(pc);
        let (_h_tx, h_rx) = watch::channel(None);
        let shared = Arc::new(Shared::default());
        spawn_links(s_rx, h_rx, shared.clone(), test_opts());
        wait_idle(&shared).await;

        let auth = login("pc-a+pc-b", SECRET);
        let request = format!(
            "GET http://{site}/x HTTP/1.1\r\nHost: {site}\r\nProxy-Authorization: Basic {auth}\r\n\r\n"
        );
        let began = std::time::Instant::now();
        let out = ask(proxy, request.clone()).await;
        assert!(out.ends_with("hello"), "{out}");
        assert!(began.elapsed() < ACK_TIMEOUT + Duration::from_secs(2));
        let began = std::time::Instant::now();
        let out = ask(proxy, request).await;
        assert!(out.ends_with("hello"), "{out}");
        assert!(
            began.elapsed() < Duration::from_secs(1),
            "the silent PC is left out"
        );
        let out = ask(
            proxy,
            format!("GET /status HTTP/1.1\r\nAuthorization: Basic {auth}\r\n\r\n"),
        )
        .await;
        assert!(out.contains("\"using\":\"pc-b\""), "{out}");
        assert!(out.contains("\"from\":\"127.0.0.1\""), "{out}");
    }

    /// The compose file names the image of this release, not `latest`: an
    /// update is a choice of the operator's.
    #[test]
    fn the_compose_files_name_this_release_and_say_tls_or_plain() {
        let image = format!(
            "ghcr.io/nailtongomes/shutup-and-run-relay:{}",
            env!("CARGO_PKG_VERSION")
        );
        let production = include_str!("../examples/relay/compose.yml");
        let dev = include_str!("../examples/relay/compose.dev.yml");
        for (name, compose) in [("compose.yml", production), ("compose.dev.yml", dev)] {
            assert!(compose.contains(&image), "examples/relay/{name}: {image}");
        }
        assert!(production.contains(TLS_CERT_ENV) && production.contains(ADMIN_TOKEN_ENV));
        assert!(!production.contains(PLAIN_ENV));
        assert!(dev.contains(&format!("{PLAIN_ENV}: \"1\"")));
        // Generic: nothing of anyone's own deployment.
        let example = include_str!("../examples/relay/.env.example");
        assert!(example.contains("RELAY_DOMAIN=relay.example.com"));
    }

    #[tokio::test]
    async fn the_list_is_on_the_agents_port_too_with_the_token() {
        let agents = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let agents_addr = agents.local_addr().unwrap();
        let relay = Relay::new(1, Some("relay-token-0123".to_string()));
        let (_kept, ..) = relay.register("pc-a", SECRET, None).unwrap();
        tokio::spawn(accept_agents(relay, agents));
        let out = ask(
            agents_addr,
            "GET /pcs HTTP/1.1\r\nAuthorization: Bearer relay-token-0123\r\n\r\n".to_string(),
        )
        .await;
        assert!(out.starts_with("HTTP/1.1 200"), "{out}");
        assert!(out.contains("\"id\":\"pc-a\""), "{out}");
        assert!(!out.contains(SECRET), "{out}");
        let out = ask(agents_addr, "GET /pcs HTTP/1.1\r\n\r\n".to_string()).await;
        assert!(out.starts_with("HTTP/1.1 401"), "{out}");
        let out = ask(agents_addr, "GET /status HTTP/1.1\r\n\r\n".to_string()).await;
        assert!(out.starts_with("HTTP/1.1 404"), "{out}");
    }

    #[test]
    fn the_log_says_each_pcs_numbers_when_they_change() {
        let relay = Relay::new(1, None);
        let (_kept, ..) = relay.register("pc-a", SECRET, None).unwrap();
        let mut last = HashMap::new();
        assert_eq!(
            relay.summary(&mut last),
            vec!["relay: PC pc-a: 1 idle, 0 open".to_string()]
        );
        assert!(
            relay.summary(&mut last).is_empty(),
            "nothing changed, nothing logged"
        );
        drop(_kept);
        let lines = relay.summary(&mut last);
        assert_eq!(lines.len(), 2, "{lines:?}");
        assert!(
            lines[0].starts_with("relay: PC pc-a disconnected, last heard"),
            "{lines:?}"
        );
        assert!(relay.summary(&mut last).is_empty(), "said once");
    }

    #[test]
    fn a_plain_request_loses_the_proxy_headers_and_keeps_the_rest() {
        let lines: Vec<String> = [
            "GET http://example.com/a?b=1 HTTP/1.1",
            "Host: example.com",
            "Proxy-Authorization: Basic cGMtYTpzZWNyZXQ=",
            "Proxy-Connection: keep-alive",
            "Accept: */*",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let request = parse_head(&lines).unwrap();
        assert_eq!(request.target, "example.com:80");
        assert_eq!(
            request.login,
            Some(("pc-a".to_string(), "secret".to_string()))
        );
        let head = String::from_utf8(request.head).unwrap();
        assert!(head.starts_with("GET /a?b=1 HTTP/1.1\r\nHost: example.com\r\nAccept: */*\r\n"));
        assert!(!head.contains("Proxy-"));
        assert!(head.ends_with("Connection: close\r\n\r\n"));
        assert!(parse_head(&["CONNECT example.com HTTP/1.1".to_string()]).is_err());
        assert!(parse_head(&["GET ftp://x/ HTTP/1.1".to_string()]).is_err());
        assert_eq!(parse_open("8101=pc-a:0123456789abcdef").unwrap().0, 8101);
        assert!(parse_open("8101=pc-a").is_err());
    }

    #[test]
    fn a_servers_request_keeps_its_path_and_loses_what_the_client_said_of_itself() {
        let lines: Vec<String> = [
            "POST /s/vm-3/v1/jobs?x=1 HTTP/1.1",
            "Host: relay.example.com:7000",
            "Authorization: Bearer abc",
            "X-Forwarded-For: 198.51.100.1",
            "Connection: keep-alive",
            "Content-Length: 2",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let (id, head) = server_head(&lines, "203.0.113.5".parse().unwrap()).unwrap();
        let head = String::from_utf8(head).unwrap();
        assert_eq!(id, "vm-3");
        assert!(head.starts_with("POST /v1/jobs?x=1 HTTP/1.1\r\n"), "{head}");
        assert!(head.contains("Authorization: Bearer abc\r\n"));
        assert!(!head.contains("198.51.100.1") && !head.contains("keep-alive"));
        assert!(head.ends_with("X-Forwarded-For: 203.0.113.5\r\nConnection: close\r\n\r\n"));
        assert_eq!(
            server_path("GET /s/vm-3 HTTP/1.1"),
            Some(("vm-3", "/".to_string()))
        );
        assert_eq!(
            server_path("GET /s/vm-3?a=b HTTP/1.1"),
            Some(("vm-3", "/?a=b".to_string()))
        );
        assert_eq!(server_path("GET /s/ HTTP/1.1"), None);
        assert_eq!(server_path("GET /pcs HTTP/1.1"), None);
        let upgrade: Vec<String> = [
            "GET /s/vm-3/x HTTP/1.1",
            "Upgrade: websocket",
            "Connection: Upgrade",
        ]
        .iter()
        .map(|s| s.to_string())
        .collect();
        let (_, head) = server_head(&upgrade, "10.0.0.1".parse().unwrap()).unwrap();
        let head = String::from_utf8(head).unwrap();
        assert!(
            head.contains("Upgrade: websocket\r\n")
                && head.ends_with("Connection: Upgrade\r\n\r\n")
        );
        let bad: Vec<String> = vec!["GET /s/vm-3/x HTTP/2".to_string()];
        assert!(server_head(&bad, "10.0.0.1".parse().unwrap()).is_err());
    }

    /// A server of the operator's (`src/reach.rs`) behind the relay: an API
    /// that says who asked, echoes a body, and upgrades.
    async fn server_behind(relay: SocketAddr, token: &str) {
        use axum::routing::{get, post};
        async fn up(mut request: axum::extract::Request) -> axum::response::Response {
            let on = hyper::upgrade::on(&mut request);
            tokio::spawn(async move {
                if let Ok(upgraded) = on.await {
                    let mut io = hyper_util::rt::TokioIo::new(upgraded);
                    let mut buf = [0u8; 5];
                    if io.read_exact(&mut buf).await.is_ok() {
                        let _ = io.write_all(&buf).await;
                    }
                }
            });
            axum::response::Response::builder()
                .status(101)
                .header("connection", "upgrade")
                .header("upgrade", "echo")
                .body(axum::body::Body::empty())
                .unwrap()
        }
        let api =
            axum::Router::new()
                .route(
                    "/who",
                    get(
                        |axum::extract::ConnectInfo(peer): axum::extract::ConnectInfo<
                            SocketAddr,
                        >| async move { format!("from {}", peer.ip()) },
                    ),
                )
                .route("/echo", post(|body: String| async move { body }))
                .route("/up", get(up));
        let line = format!("sar://vm-3:{SECRET}@{relay}?token={}", servers_token(token));
        crate::reach::spawn(crate::reach::parse(&line).unwrap(), api);
    }

    #[tokio::test]
    async fn a_server_is_reached_through_the_relay_and_is_no_pc() {
        let token = "the-operators-token-0123456789";
        let agents = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let agents_addr = agents.local_addr().unwrap();
        let proxy = TcpListener::bind("127.0.0.1:0").await.unwrap();
        let proxy_addr = proxy.local_addr().unwrap();
        let relay = Relay::new(proxy_addr.port(), Some(token.to_string()));
        tokio::spawn(accept_agents(relay.clone(), agents));
        tokio::spawn(accept_proxy(relay.clone(), proxy, None));

        // Not connected yet: said so, with when to try again.
        let out = ask(
            agents_addr,
            "GET /s/vm-3/who HTTP/1.1\r\nHost: x\r\n\r\n".into(),
        )
        .await;
        assert!(
            out.starts_with("HTTP/1.1 503") && out.contains("Retry-After: 10"),
            "{out}"
        );

        server_behind(agents_addr, token).await;
        for _ in 0..100 {
            if relay
                .pools
                .lock()
                .unwrap()
                .get("vm-3")
                .is_some_and(|p| !p.idle.is_empty())
            {
                break;
            }
            tokio::time::sleep(Duration::from_millis(50)).await;
        }

        // A request, served as the address the relay saw, never this
        // machine's loopback.
        let out = ask(
            agents_addr,
            "GET /s/vm-3/who HTTP/1.1\r\nHost: x\r\n\r\n".into(),
        )
        .await;
        assert!(out.starts_with("HTTP/1.1 200"), "{out}");
        assert!(out.ends_with("from 0.0.0.0"), "{out}");
        // A body, and many requests in a row: each takes a connection, and
        // the server dials the next.
        for i in 0..20 {
            let body = format!("payload {i}");
            let out = ask(
                agents_addr,
                format!(
                    "POST /s/vm-3/echo HTTP/1.1\r\nHost: x\r\nContent-Length: {}\r\nConnection: keep-alive\r\n\r\n{body}",
                    body.len()
                ),
            )
            .await;
            assert!(out.ends_with(&body), "{out}");
        }
        // An upgrade: the bytes after it cross both ways (a job's screen).
        let mut s = TcpStream::connect(agents_addr).await.unwrap();
        s.write_all(
            b"GET /s/vm-3/up HTTP/1.1\r\nHost: x\r\nUpgrade: echo\r\nConnection: Upgrade\r\n\r\n",
        )
        .await
        .unwrap();
        let mut reader = BufReader::new(s);
        let mut line = String::new();
        reader.read_line(&mut line).await.unwrap();
        assert!(line.starts_with("HTTP/1.1 101"), "{line}");
        loop {
            line.clear();
            reader.read_line(&mut line).await.unwrap();
            if line == "\r\n" {
                break;
            }
        }
        reader.get_mut().write_all(b"ping!").await.unwrap();
        let mut echo = [0u8; 5];
        reader.read_exact(&mut echo).await.unwrap();
        assert_eq!(&echo, b"ping!");

        // Its id and password are no login of the proxy, and the operator
        // cannot take its password.
        let auth = login("vm-3", SECRET);
        let out = ask(
            proxy_addr,
            format!(
                "CONNECT example.com:443 HTTP/1.1\r\nProxy-Authorization: Basic {auth}\r\n\r\n"
            ),
        )
        .await;
        assert!(out.starts_with("HTTP/1.1 407"), "{out}");
        let out = ask(
            agents_addr,
            format!("GET /pcs/vm-3/secret HTTP/1.1\r\nAuthorization: Bearer {token}\r\n\r\n"),
        )
        .await;
        assert!(out.starts_with("HTTP/1.1 404"), "{out}");
        // The list names it apart from the PCs.
        let out = ask(
            agents_addr,
            format!("GET /pcs HTTP/1.1\r\nAuthorization: Bearer {token}\r\n\r\n"),
        )
        .await;
        let body: serde_json::Value =
            serde_json::from_str(out.split("\r\n\r\n").nth(1).unwrap()).unwrap();
        assert_eq!(body["pcs"].as_array().unwrap().len(), 0, "{body}");
        assert_eq!(body["servers"][0]["id"], "vm-3");
        assert_eq!(body["servers"][0]["connected"], true);
        // Suspended by the operator: refused at the relay.
        relay.suspended.lock().unwrap().insert("vm-3".into());
        let out = ask(agents_addr, "GET /s/vm-3/who HTTP/1.1\r\n\r\n".into()).await;
        assert!(out.starts_with("HTTP/1.1 403"), "{out}");
    }

    #[test]
    fn a_server_joins_with_the_servers_token_only() {
        let relay = Relay::new(0, Some("pcs-token-0123456789".into()));
        let servers = servers_token("pcs-token-0123456789");
        let hello = |token: &str| format!("SAR2 vm-3 {SECRET} {token} v=0.2.50,k=server");
        assert!(admitted(&relay, &hello(&servers)).is_ok());
        // The PCs' token makes a PC, never a server.
        assert_eq!(
            admitted(&relay, &hello("pcs-token-0123456789")).unwrap_err(),
            "wrong or missing servers' token"
        );
        assert!(admitted(
            &relay,
            &format!("SAR2 pc-1 {SECRET} pcs-token-0123456789 v=0.2.50")
        )
        .is_ok());
        // No public server, and none on a relay with no token at all.
        let public = Relay::serving(0, Some("pcs-token-0123456789".into()), Vec::new(), true);
        assert!(admitted(&public, &format!("SAR2 vm-3 {SECRET} v=0.2.50,k=server")).is_err());
        let open = Relay::new(0, None);
        assert!(admitted(&open, &hello(&servers)).is_err());
    }

    #[test]
    fn a_server_token_joins_as_its_own_id_only() {
        let relay = Relay::new(0, Some("pcs-token-0123456789".into()));
        let own = server_token("pcs-token-0123456789", "cli-vm-1");
        assert_ne!(own, servers_token("pcs-token-0123456789"));
        let hello = |id: &str| format!("SAR2 {id} {SECRET} {own} v=0.3.1,k=server");
        let (id, _, about, _) = admitted(&relay, &hello("cli-vm-1")).unwrap();
        assert_eq!(id, "cli-vm-1");
        assert!(about.server);
        // Not another server's id, and never a PC.
        assert_eq!(
            admitted(&relay, &hello("vm-3")).unwrap_err(),
            "wrong or missing servers' token"
        );
        assert!(admitted(&relay, &format!("SAR2 cli-vm-1 {SECRET} {own} v=0.3.1")).is_err());
        // Under another operator token it is nothing.
        let other = Relay::new(0, Some("another-token-0123456789".into()));
        assert!(admitted(&other, &hello("cli-vm-1")).is_err());
    }
}
