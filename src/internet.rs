//! Lend only the internet connection. A PC that cannot run containers (no
//! WSL, too little memory) can still let the operator's containers reach
//! sites from its residential address.
//!
//! The PC dials out to a relay the operator runs (`shutup-and-run relay`,
//! `src/relay.rs`) and keeps a few idle TCP connections open to it. When a
//! container asks the relay's HTTP proxy for `host:port`, the relay sends that
//! line down one idle connection; this side dials the site and then copies
//! bytes both ways. No port is opened on the PC or its router, and nothing
//! else runs: no Docker, no WSL.
//!
//! The line protocol, one connection per proxied stream, no multiplexing:
//!
//! ```text
//! PC    -> relay  SAR2 <id> <secret> [<relay token>] [v=<version>[,w=<wait code>[,r=<secs>]]]
//! relay -> PC     OK <proxy port>      | NO <reason>
//! PC    -> relay  P                    (every 10 s while idle; the relay echoes it)
//!                                      (a connection whose greeting has `w=` only pings: it says the PC waits)
//! relay -> PC     C <host>:<port>
//! PC    -> relay  A                    (at once: the link is alive; else the relay tries another)
//! PC    -> relay  OK                   | NO <reason>
//! ...the raw bytes of the stream, both ways, until either side closes
//! ```
//!
//! A mode of its own, apart from the worker: its own file (`internet.json`),
//! its own process (`internet serve`, a logon task on Windows, a systemd unit
//! on Linux) and its own read-only page on 127.0.0.1:8788. It must run on a
//! PC where there is no worker. Every new stream waits, like a new job, while
//! the worker is paused, outside `lend_hours`, on a low battery, while the
//! person presents and on a metered network (`src/lending.rs`). A stream
//! already open is never cut for any of them.
//!
//! Alpha: the link to the relay is plain TCP, and the relay accepts any PC.
//! See docs/INTERNET.md for what that costs and what comes next.

use crate::cli::{check, soft, Check};
use crate::lending::Hold;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::net::{IpAddr, SocketAddr};
use std::path::{Path, PathBuf};
use std::pin::Pin;
use std::process::ExitCode;
use std::sync::atomic::{AtomicU64, AtomicUsize, Ordering};
use std::sync::{Arc, Mutex};
use std::task::{Context, Poll};
use std::time::Duration;
use tokio::io::{AsyncBufReadExt, AsyncRead, AsyncReadExt, AsyncWrite, AsyncWriteExt, ReadBuf};
use tokio::net::TcpStream;
use tokio::sync::watch;

/// The first word a PC sends. A new protocol gets a new word.
pub(crate) const HELLO: &str = "SAR2";
/// The page of this mode. 8787 is the worker's.
pub const PAGE_LISTEN: &str = "127.0.0.1:8788";
/// Idle connections kept open to the relay, each ready for one stream.
/// Chrome opens 10 to 30 for one page; an idle one costs a socket. Sized
/// for a burst of containers (docs/INTERNET.md, "How many at once"): with
/// 32, a burst of 140 streams opened within 0.8 s at an 80 ms round trip;
/// with 64, within 0.5 s (tests/internet/relay-load.py).
pub(crate) const IDLE_CONNECTIONS: usize = 64;
/// Streams open at once. Above it no idle connection is replaced.
const MAX_STREAMS: usize = 512;
const DIAL_TIMEOUT: Duration = Duration::from_secs(10);
/// Per address of a site: a home with broken IPv6 must not cost 10 s a stream.
const ADDRESS_TIMEOUT: Duration = Duration::from_secs(3);
/// A stream with no byte either way for this long is closed: after a sleep
/// its other end is gone, and it would hold a place under MAX_STREAMS.
pub(crate) const STREAM_IDLE: Duration = Duration::from_secs(10 * 60);
pub(crate) const REPLY_TIMEOUT: Duration = Duration::from_secs(15);
const BACKOFF_MIN: Duration = Duration::from_secs(1);
const BACKOFF_MAX: Duration = Duration::from_secs(30);
/// How often the file and the waits are read again, and the status written.
const TICK: Duration = Duration::from_secs(5);
/// The status file is written at least this often, so a reader can tell a
/// process that stopped from one with nothing new.
const STATUS_EVERY: Duration = Duration::from_secs(30);
/// Older than this, the status file is from a process that is gone.
const STALE_SECS: i64 = 90;
/// The longest protocol line either side reads.
pub(crate) const LINE_MAX: usize = 512;

pub const TASK_NAME: &str = "shutup-and-run-internet";
const UNIT_PATH: &str = "/etc/systemd/system/shutup-and-run-internet.service";

const FILE: &str = "internet.json";
const STATUS_FILE: &str = "internet-status.json";
const LOG_FILE: &str = "internet.log";
const LOCK_FILE: &str = "internet.lock";

pub const NOT_RUNNING: &str = "INTERNET_NOT_RUNNING";
pub const RELAY_UNREACHABLE: &str = "INTERNET_RELAY_UNREACHABLE";
pub const REFUSED: &str = "INTERNET_REFUSED";
pub const WAITING: &str = "INTERNET_WAITING";
/// A wait of this mode only: the day's bytes reached `--max-day`.
pub const DAILY_LIMIT: &str = "INTERNET_DAILY_LIMIT";
/// The hold code of `internet pause` and the page's button.
pub const PAUSED: &str = "INTERNET_PAUSED";
/// The relay's certificate was refused (`relay_tls`): no fallback to plain.
pub const CERTIFICATE: &str = "INTERNET_RELAY_CERTIFICATE";
/// `internet.json` is there but does not read: never taken as "off" or as a
/// new PC, which would make a new id and password without a word.
pub const SETTINGS_UNREADABLE: &str = "INTERNET_SETTINGS_UNREADABLE";

/// Where this mode keeps its files: beside the supervisor's on Windows,
/// beside the job history on Linux, in Termux's home on a phone.
pub fn dir() -> PathBuf {
    if cfg!(windows) {
        crate::wsl::data_dir()
    } else if crate::android::PHONE {
        crate::android::data_dir()
    } else {
        PathBuf::from("/var/lib/shutup-and-run")
    }
}

// ---------------------------------------------------------------------------
// The file

/// `internet.json`, mode 600. Written only by `internet on` and `internet off`.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Settings {
    pub enabled: bool,
    /// The relay's address for PCs, `host:port`.
    pub relay: String,
    /// The proxy user name: which PC a container goes out through.
    pub id: String,
    /// The proxy password. Generated here; the operator gets it from the
    /// person at the PC (`internet credentials`, or the page).
    pub secret: String,
    /// When the PC lends its connection, in the syntax of `lend_hours`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub lend_hours: Option<String>,
    /// The person accepted that streams spend a metered network's data.
    #[serde(default)]
    pub metered: bool,
    /// The owner accepted that streams start while a program is in full
    /// screen: a machine no one sits at, such as a virtual machine.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub lend_on_presenting: bool,
    /// A phone also shares on mobile data (and on a network it cannot
    /// name); without it, only on Wi-Fi. Only on Android.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub mobile_data: bool,
    /// At most this many bytes a day (received and sent), on the PC's clock.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_day_bytes: Option<u64>,
    /// What the operator's relay asks of every PC, when it asks.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_token: Option<String>,
    /// The relay speaks TLS (`sars://`, `--tls`): never plain TCP then.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub relay_tls: bool,
    /// The SHA-256 of the relay's certificate (`AB:CD:...`), for a
    /// self-signed one; without it, the authorities Mozilla trusts.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub relay_pin: Option<String>,
    /// When it was turned on at this PC: the person's consent.
    pub consent_at: String,
    /// New streams wait until then (unix seconds): `internet pause`, or the
    /// page's button. `on` and `resume` clear it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub paused_until: Option<i64>,
    /// Windows: started at boot as SYSTEM, with no one logged on (a
    /// machine that only lends, such as a virtual machine), instead of at
    /// the person's logon. `internet on --at-boot`, as an administrator.
    #[serde(default, skip_serializing_if = "std::ops::Not::not")]
    pub at_boot: bool,
}

impl Settings {
    /// The fields a connection to the relay is made of: when one changes,
    /// every link starts over.
    fn same_link(&self, other: &Settings) -> bool {
        self.relay == other.relay
            && self.id == other.id
            && self.secret == other.secret
            && self.relay_token == other.relay_token
            && self.relay_tls == other.relay_tls
            && self.relay_pin == other.relay_pin
    }
}

/// None when this mode was never turned on here; an error when the file is
/// there but does not read (a cut write, a hand edit). The error names the
/// file and what is wrong, never a value of it.
pub fn load_settings(dir: &Path) -> Result<Option<Settings>, String> {
    let path = dir.join(FILE);
    let text = match std::fs::read_to_string(&path) {
        Ok(text) => text,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(format!("{}: {e}", path.display())),
    };
    serde_json::from_str(&text).map(Some).map_err(|e| {
        format!(
            "{}: not valid ({}, line {} column {})",
            path.display(),
            match e.classify() {
                serde_json::error::Category::Io => "unreadable",
                serde_json::error::Category::Syntax => "broken JSON",
                serde_json::error::Category::Data => "a field is wrong",
                serde_json::error::Category::Eof => "cut short",
            },
            e.line(),
            e.column()
        )
    })
}

/// For what only shows: an unreadable file reads as none here, and
/// `checks_if_configured`, `summary` and `status` say it is unreadable.
pub fn read_settings(dir: &Path) -> Option<Settings> {
    load_settings(dir).ok().flatten()
}

/// The doctor's and `status`'s line for an unreadable `internet.json`.
fn unreadable_check(detail: &str) -> Check {
    check("internet", false, detail.to_string()).coded(SETTINGS_UNREADABLE)
}

/// The error of an unreadable `internet.json`, with its next step.
fn unreadable(detail: &str) -> String {
    format!(
        "{SETTINGS_UNREADABLE}: {detail}. {}",
        crate::hints::hint(SETTINGS_UNREADABLE)
    )
}

fn write_settings(dir: &Path, settings: &Settings) -> std::io::Result<()> {
    let path = dir.join(FILE);
    let text = serde_json::to_string_pretty(settings).map_err(std::io::Error::other)?;
    // Mode 600 from its first byte: it holds the password.
    crate::config::write_private(&path, text.as_bytes())
}

/// A name or a secret on a protocol line: no space, nothing to escape.
pub(crate) fn valid_word(text: &str, len: std::ops::RangeInclusive<usize>) -> bool {
    len.contains(&text.len())
        && text
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || "-_.".contains(c))
}

/// `host:port`, with a port that is a number and no character that could
/// end a protocol line.
pub(crate) fn valid_target(target: &str) -> bool {
    let Some((host, port)) = target.rsplit_once(':') else {
        return false;
    };
    !host.is_empty()
        && target.len() <= 300
        && port.parse::<u16>().is_ok_and(|p| p > 0)
        && target.chars().all(|c| c.is_ascii_graphic())
}

/// The PC's name, cleaned, and four random hex digits: two PCs with the same
/// name do not take each other's place on the relay.
fn default_id() -> String {
    let raw = ["COMPUTERNAME", "HOSTNAME"]
        .iter()
        .find_map(|key| std::env::var(key).ok())
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .unwrap_or_default();
    let name: String = raw
        .trim()
        .to_ascii_lowercase()
        .chars()
        .map(|c| if c.is_ascii_alphanumeric() { c } else { '-' })
        .take(40)
        .collect();
    let name = name.trim_matches('-');
    let suffix = &crate::launcher::random_id()[..4];
    if name.is_empty() {
        format!("{}-{suffix}", unnamed())
    } else {
        format!("{name}-{suffix}")
    }
}

// ---------------------------------------------------------------------------
// The status the process writes

#[derive(Clone, Debug, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Status {
    pub version: String,
    pub pid: u32,
    /// `connected`, `connecting`, `waiting` or `refused`.
    pub state: String,
    pub relay: String,
    pub id: String,
    /// The relay's proxy port, as the relay said in its answer.
    pub proxy_port: Option<u16>,
    /// Idle connections open to the relay.
    pub idle: usize,
    /// Streams open now.
    pub streams: usize,
    /// Bytes from the sites to the PC, since `counting_since`, across restarts.
    pub bytes_received: u64,
    /// Bytes from the PC to the sites.
    pub bytes_sent: u64,
    pub counting_since: String,
    /// The PC's day (days since 1970 on its clock) and the bytes of that day.
    #[serde(default)]
    pub day: i64,
    #[serde(default)]
    pub day_bytes: u64,
    pub connected_since: Option<String>,
    pub last_error: Option<String>,
    pub hold: Option<Hold>,
    /// The network the phone's traffic leaves through. Only on Android.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub network: Option<crate::android::Seen>,
    /// The phone's battery, when Termux:API reads it. Only on Android.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery: Option<crate::android::Battery>,
    /// Why a phone reads no battery (`TERMUX_API_MISSING`,
    /// `TERMUX_API_NO_ANSWER`). Only on Android.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub battery_unread: Option<String>,
    pub updated_at: String,
}

pub fn read_status(dir: &Path) -> Option<Status> {
    let text = std::fs::read_to_string(dir.join(STATUS_FILE)).ok()?;
    serde_json::from_str(&text).ok()
}

/// What the streams and the connections share with the status writer.
#[derive(Default)]
pub(crate) struct Shared {
    idle: AtomicUsize,
    streams: AtomicUsize,
    received: AtomicU64,
    sent: AtomicU64,
    connected_since: Mutex<Option<i64>>,
    proxy_port: Mutex<Option<u16>>,
    pub(crate) last_error: Mutex<Option<String>>,
    refused: Mutex<Option<String>>,
    /// Counts the phone's changes of network: a link made before the last
    /// one is dead, and a link waiting to dial again dials now.
    epoch: AtomicU64,
    kick: tokio::sync::Notify,
    /// A relay older than 0.2.43, which refused the word after the token
    /// (`relay::Hello`): greeted without it from then on.
    plain: Mutex<Option<String>>,
}

impl Shared {
    /// The network changed (another Wi-Fi, mobile data, a new address, the
    /// signal back): every idle link is dialed again now, not after 30 s of
    /// silence or a backoff.
    pub(crate) fn network_changed(&self) {
        self.epoch.fetch_add(1, Ordering::Relaxed);
        self.kick.notify_waiters();
    }

    fn error(&self, text: String) {
        *self.last_error.lock().unwrap() = Some(text);
    }

    pub(crate) fn bytes(&self) -> (u64, u64) {
        (
            self.received.load(Ordering::Relaxed),
            self.sent.load(Ordering::Relaxed),
        )
    }

    pub(crate) fn idle(&self) -> usize {
        self.idle.load(Ordering::Relaxed)
    }

    fn plain(&self, relay: &str) -> bool {
        self.plain.lock().unwrap().as_deref() == Some(relay)
    }
}

/// A connection to the relay: TCP and, when the settings say so, TLS with
/// the relay's certificate checked. Never plain instead.
async fn connect_relay(current: &Settings) -> Result<crate::tls::Stream, String> {
    dial_relay(
        &current.relay,
        current.relay_tls,
        current.relay_pin.as_deref(),
    )
    .await
}

/// `connect_relay`, from its three fields: also a server's, which dials the
/// relay to be reached (`src/reach.rs`).
pub(crate) async fn dial_relay(
    relay: &str,
    tls: bool,
    pin: Option<&str>,
) -> Result<crate::tls::Stream, String> {
    let tcp = tokio::time::timeout(DIAL_TIMEOUT, TcpStream::connect(relay))
        .await
        .map_err(|_| format!("the relay {relay} did not answer in 10s"))?
        .map_err(|e| format!("the relay {relay}: {e}"))?;
    let _ = tcp.set_nodelay(true);
    if !tls {
        return Ok(Box::new(tcp));
    }
    crate::tls::connect(tcp, relay, pin)
        .await
        .map_err(|e| format!("the relay {relay}: {e}"))
}

/// The greeting, with what this PC says of itself when the relay takes it.
fn greeting(current: &Settings, about: Option<&crate::relay::Hello>) -> String {
    let token = current
        .relay_token
        .as_deref()
        .map_or(String::new(), |t| format!(" {t}"));
    let about = about.map_or(String::new(), |about| format!(" {}", about.word()));
    format!("{HELLO} {} {}{token}{about}\n", current.id, current.secret)
}

/// What an older relay answers a greeting with the word after the token.
const OLD_RELAY: &str = "not a shutup-and-run PC";

fn about(wait: Option<&Hold>) -> crate::relay::Hello {
    crate::relay::Hello {
        version: Some(env!("CARGO_PKG_VERSION").to_string()),
        wait: wait.map(|hold| {
            let left = hold
                .resumes_at
                .map(|at| (at - crate::status::now_unix()).max(0) as u64);
            (hold.code.clone(), left)
        }),
        server: false,
    }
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

fn state_of(shared: &Shared, hold: &Option<Hold>) -> &'static str {
    if hold.is_some() {
        "waiting"
    } else if shared.refused.lock().unwrap().is_some() {
        "refused"
    } else if shared.idle() > 0 || shared.streams.load(Ordering::Relaxed) > 0 {
        "connected"
    } else {
        "connecting"
    }
}

// ---------------------------------------------------------------------------
// The PC's side

/// What a test changes. The defaults are what runs.
#[derive(Clone, Copy, Debug)]
pub(crate) struct Opts {
    /// A stream to this PC's own network or loopback. Only tests: on a PC it
    /// would hand the operator the router's page and the worker's.
    pub private_ok: bool,
    pub ping: Duration,
    /// No word from the relay for this long: the link is dead (the PC slept,
    /// the network changed), and a new one is dialed.
    pub silent: Duration,
}

impl Default for Opts {
    fn default() -> Self {
        Opts {
            private_ok: false,
            ping: Duration::from_secs(10),
            silent: Duration::from_secs(30),
        }
    }
}

/// Starts the idle connections. They follow `settings` and `hold` as those
/// change, and end with the runtime.
pub(crate) fn spawn_links(
    settings: watch::Receiver<Settings>,
    hold: watch::Receiver<Option<Hold>>,
    shared: Arc<Shared>,
    opts: Opts,
) {
    for _ in 0..IDLE_CONNECTIONS {
        let (settings, hold, shared) = (settings.clone(), hold.clone(), shared.clone());
        crate::alive::keep("a connection to the relay", move || {
            slot(settings.clone(), hold.clone(), shared.clone(), opts)
        });
    }
    tokio::spawn(tell_waits(settings, hold, shared, opts));
}

/// While this PC waits (paused, on battery, presenting, a metered network,
/// its day's data used), one connection tells the relay why, so that the
/// operator sees it waiting and not down. It carries no stream: the relay
/// never claims it. It ends when the wait ends or changes.
async fn tell_waits(
    settings: watch::Receiver<Settings>,
    mut hold: watch::Receiver<Option<Hold>>,
    shared: Arc<Shared>,
    opts: Opts,
) {
    loop {
        let waiting = hold.borrow().clone();
        let current = settings.borrow().clone();
        if let Some(waiting) = waiting.filter(|_| !shared.plain(&current.relay)) {
            let pause = match tell_wait(&current, &waiting, &settings, &hold, &shared, opts).await {
                Ok(()) => BACKOFF_MIN,
                // The relay is away: the idle connections say so already.
                Err(_) => BACKOFF_MAX,
            };
            tokio::select! {
                () = tokio::time::sleep(pause) => {}
                changed = hold.changed() => if changed.is_err() { return },
            }
        } else if hold.changed().await.is_err() {
            return;
        }
    }
}

/// One connection that says this PC waits, until the wait ends or changes.
async fn tell_wait(
    current: &Settings,
    waiting: &Hold,
    settings: &watch::Receiver<Settings>,
    hold: &watch::Receiver<Option<Hold>>,
    shared: &Shared,
    opts: Opts,
) -> Result<(), String> {
    let stream = connect_relay(current).await?;
    let mut s = tokio::io::BufReader::new(stream);
    s.write_all(greeting(current, Some(&about(Some(waiting)))).as_bytes())
        .await
        .map_err(|e| e.to_string())?;
    let reply = tokio::time::timeout(REPLY_TIMEOUT, read_line(&mut s))
        .await
        .map_err(|_| "no greeting".to_string())??;
    if reply
        .strip_prefix("NO")
        .is_some_and(|why| why.trim() == OLD_RELAY)
    {
        *shared.plain.lock().unwrap() = Some(current.relay.clone());
    }
    if !reply.starts_with("OK") {
        return Err(reply);
    }
    let same = |now: &Option<Hold>| now.as_ref().is_some_and(|h| h.code == waiting.code);
    let mut buf = Vec::new();
    let mut heard = tokio::time::Instant::now();
    loop {
        match tokio::time::timeout(opts.ping, read_until_capped(&mut s, &mut buf)).await {
            Err(_) => {
                if !same(&hold.borrow()) || *settings.borrow() != *current {
                    return Ok(());
                }
                if heard.elapsed() >= opts.silent {
                    return Err("the relay stopped answering".to_string());
                }
                s.write_all(b"P\n").await.map_err(|e| e.to_string())?;
            }
            Ok(Ok(true)) if take_line(&mut buf) == "P" => heard = tokio::time::Instant::now(),
            Ok(Ok(_)) => return Err("the relay closed the connection".to_string()),
            Ok(Err(e)) => return Err(e),
        }
    }
}

enum Ended {
    /// It carries a stream now; a new idle connection takes its place.
    Claimed,
    /// It was closed on purpose: a wait began or the file changed.
    Closed,
}

async fn slot(
    settings: watch::Receiver<Settings>,
    mut hold: watch::Receiver<Option<Hold>>,
    shared: Arc<Shared>,
    opts: Opts,
) {
    let mut backoff = BACKOFF_MIN;
    loop {
        while hold.borrow().is_some() {
            if hold.changed().await.is_err() {
                return;
            }
        }
        if shared.streams.load(Ordering::Relaxed) >= MAX_STREAMS {
            tokio::time::sleep(Duration::from_secs(1)).await;
            continue;
        }
        let current = settings.borrow().clone();
        let began = tokio::time::Instant::now();
        match link(&current, &settings, &hold, &shared, opts).await {
            Ok(Ended::Claimed) => backoff = BACKOFF_MIN,
            Ok(Ended::Closed) => {
                backoff = BACKOFF_MIN;
                tokio::time::sleep(BACKOFF_MIN).await;
            }
            Err(e) => {
                shared.error(e);
                // A link that worked for a while starts over from the shortest wait.
                if began.elapsed() > BACKOFF_MAX {
                    backoff = BACKOFF_MIN;
                }
                // Apart in time, so four connections do not knock together.
                let roll = crate::launcher::random_id();
                let jitter =
                    Duration::from_millis(u64::from_str_radix(&roll[..3], 16).unwrap_or(0) % 1000);
                tokio::select! {
                    () = tokio::time::sleep(backoff + jitter) => {
                        backoff = (backoff * 2).min(BACKOFF_MAX);
                    }
                    // A new network: the relay may be reachable now.
                    () = shared.kick.notified() => {
                        backoff = BACKOFF_MIN;
                        tokio::time::sleep(jitter).await;
                    }
                }
            }
        }
    }
}

/// One idle connection, from the dial to its claim or its end.
async fn link(
    current: &Settings,
    settings: &watch::Receiver<Settings>,
    hold: &watch::Receiver<Option<Hold>>,
    shared: &Arc<Shared>,
    opts: Opts,
) -> Result<Ended, String> {
    let epoch = shared.epoch.load(Ordering::Relaxed);
    let stream = connect_relay(current).await?;
    let mut s = tokio::io::BufReader::new(stream);
    // The version, unless this relay is older than 0.2.43 and refused it.
    let plain = shared.plain(&current.relay);
    let about = about(None);
    s.write_all(greeting(current, (!plain).then_some(&about)).as_bytes())
        .await
        .map_err(|e| format!("the relay {}: {e}", current.relay))?;
    let reply = tokio::time::timeout(REPLY_TIMEOUT, read_line(&mut s))
        .await
        .map_err(|_| format!("the relay {} did not greet back", current.relay))??;
    if !plain
        && reply
            .strip_prefix("NO")
            .is_some_and(|why| why.trim() == OLD_RELAY)
    {
        *shared.plain.lock().unwrap() = Some(current.relay.clone());
        return Err(format!("the relay {} is older than 0.2.43", current.relay));
    }
    if let Some(reason) = reply.strip_prefix("NO") {
        let reason = reason.trim().to_string();
        *shared.refused.lock().unwrap() = Some(reason.clone());
        return Err(format!("the relay refused this PC: {reason}"));
    }
    let Some(port) = reply.strip_prefix("OK") else {
        return Err(format!("the relay answered {reply:?}"));
    };
    *shared.refused.lock().unwrap() = None;
    *shared.last_error.lock().unwrap() = None;
    *shared.proxy_port.lock().unwrap() = port.trim().parse().ok();
    shared
        .connected_since
        .lock()
        .unwrap()
        .get_or_insert_with(crate::status::now_unix);
    let idle = Count::up(&shared.idle);

    let mut buf = Vec::new();
    let mut heard = tokio::time::Instant::now();
    loop {
        // Waits for a kick registered before the epoch is read: one that
        // comes in between is not lost.
        let kicked = shared.kick.notified();
        tokio::pin!(kicked);
        kicked.as_mut().enable();
        if shared.epoch.load(Ordering::Relaxed) != epoch {
            return Ok(Ended::Closed);
        }
        let read = tokio::select! {
            read = tokio::time::timeout(opts.ping, read_until_capped(&mut s, &mut buf)) => read,
            () = &mut kicked => return Ok(Ended::Closed),
        };
        match read {
            Err(_) => {
                if heard.elapsed() >= opts.silent {
                    return Err("the relay stopped answering".to_string());
                }
                if hold.borrow().is_some() || *settings.borrow() != *current {
                    return Ok(Ended::Closed);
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
                let Some(target) = line.strip_prefix("C ").map(str::to_string) else {
                    return Err(format!("the relay sent {line:?}"));
                };
                drop(idle);
                // At once, before the site is dialed: the relay tries another
                // link when this one does not say it is alive.
                s.write_all(b"A\n")
                    .await
                    .map_err(|e| format!("the relay: {e}"))?;
                let shared = shared.clone();
                let waiting = hold.borrow().clone();
                tokio::spawn(async move { carry(s, target, waiting, shared, opts).await });
                return Ok(Ended::Claimed);
            }
        }
    }
}

/// One stream: dial the site, say so, copy both ways.
async fn carry(
    mut relay: tokio::io::BufReader<crate::tls::Stream>,
    target: String,
    waiting: Option<Hold>,
    shared: Arc<Shared>,
    opts: Opts,
) {
    let site = match waiting {
        Some(hold) => Err(format!("this PC waits: {}", hold.detail)),
        None => dial(&target, opts.private_ok).await,
    };
    let site = match site {
        Ok(site) => site,
        Err(reason) => {
            let reason: String = reason.chars().filter(|c| !c.is_control()).collect();
            let _ = relay.write_all(format!("NO {reason}\n").as_bytes()).await;
            return;
        }
    };
    if relay.write_all(b"OK\n").await.is_err() {
        return;
    }
    let _open = Count::up(&shared.streams);
    let mut site = Counted {
        inner: site,
        read: &shared.received,
        written: &shared.sent,
    };
    splice(&mut relay, &mut site, STREAM_IDLE).await;
}

/// Copies both ways until both ends close, or until no byte has crossed
/// either way for `idle`. What it copied, a to b and b to a.
pub(crate) async fn splice<A, B>(a: &mut A, b: &mut B, idle: Duration) -> (u64, u64)
where
    A: AsyncRead + AsyncWrite + Unpin,
    B: AsyncRead + AsyncWrite + Unpin,
{
    let (from_a, to_a) = (AtomicU64::new(0), AtomicU64::new(0));
    let mut a = Counted {
        inner: a,
        read: &from_a,
        written: &to_a,
    };
    let copy = tokio::io::copy_bidirectional(&mut a, b);
    tokio::pin!(copy);
    // Checked once every `idle`: a stream is closed between one and two
    // `idle` after its last byte.
    let mut seen = 0;
    loop {
        tokio::select! {
            _ = &mut copy => break,
            _ = tokio::time::sleep(idle) => {
                let now = from_a.load(Ordering::Relaxed) + to_a.load(Ordering::Relaxed);
                if now == seen {
                    break;
                }
                seen = now;
            }
        }
    }
    (from_a.load(Ordering::Relaxed), to_a.load(Ordering::Relaxed))
}

/// The site's first address that is on the internet, connected. One on this
/// PC's own network is refused, and the address checked is the one dialed,
/// so a name that resolves twice cannot swap it.
async fn dial(target: &str, private_ok: bool) -> Result<TcpStream, String> {
    if !valid_target(target) {
        return Err("not host:port".to_string());
    }
    let addrs: Vec<SocketAddr> =
        tokio::time::timeout(DIAL_TIMEOUT, tokio::net::lookup_host(target))
            .await
            .map_err(|_| format!("{target}: no DNS answer in 10s"))?
            .map_err(|e| format!("{target}: {e}"))?
            .collect();
    // IPv4 first: a home with broken IPv6 is common, and the address a site
    // sees should be the one `api.ipify.org` shows. IPv6 only when there is
    // no IPv4 that answers.
    let mut allowed: Vec<SocketAddr> = addrs
        .iter()
        .copied()
        .filter(|a| private_ok || is_public(a.ip()))
        .collect();
    allowed.sort_by_key(|a| a.is_ipv6());
    if allowed.is_empty() {
        return Err(if addrs.is_empty() {
            format!("{target}: no address")
        } else {
            format!("{target} is on this PC's own network, which is not lent")
        });
    }
    let mut last = String::new();
    for addr in allowed {
        match tokio::time::timeout(ADDRESS_TIMEOUT, TcpStream::connect(addr)).await {
            Ok(Ok(stream)) => {
                let _ = stream.set_nodelay(true);
                return Ok(stream);
            }
            Ok(Err(e)) => last = format!("{target}: {e}"),
            Err(_) => last = format!("{target} ({addr}): no answer in 3s"),
        }
    }
    Err(last)
}

/// An address on the internet: not loopback, not a private or link-local
/// network, not the carrier's NAT range, not multicast or reserved.
pub(crate) fn is_public(ip: IpAddr) -> bool {
    match ip {
        IpAddr::V4(v4) => {
            let [a, b, ..] = v4.octets();
            !(v4.is_loopback()
                || v4.is_private()
                || v4.is_link_local()
                || v4.is_unspecified()
                || v4.is_broadcast()
                || v4.is_multicast()
                || v4.is_documentation()
                || a == 0
                || a >= 240
                || (a == 100 && (64..128).contains(&b))
                || (a == 198 && (18..20).contains(&b))
                || (a == 192 && b == 0 && v4.octets()[2] == 0))
        }
        IpAddr::V6(v6) => {
            if let Some(v4) = v6.to_ipv4_mapped() {
                return is_public(IpAddr::V4(v4));
            }
            let first = v6.segments()[0];
            !(v6.is_loopback()
                || v6.is_unspecified()
                || v6.is_multicast()
                || (first & 0xfe00) == 0xfc00
                || (first & 0xffc0) == 0xfe80)
        }
    }
}

/// One side of a stream, counting what is read from it and written to it.
pub(crate) struct Counted<'a, S> {
    pub inner: S,
    pub read: &'a AtomicU64,
    pub written: &'a AtomicU64,
}

impl<S: AsyncRead + Unpin> AsyncRead for Counted<'_, S> {
    fn poll_read(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &mut ReadBuf<'_>,
    ) -> Poll<std::io::Result<()>> {
        let before = buf.filled().len();
        let poll = Pin::new(&mut self.inner).poll_read(cx, buf);
        let read = buf.filled().len() - before;
        self.read.fetch_add(read as u64, Ordering::Relaxed);
        poll
    }
}

impl<S: AsyncWrite + Unpin> AsyncWrite for Counted<'_, S> {
    fn poll_write(
        mut self: Pin<&mut Self>,
        cx: &mut Context<'_>,
        buf: &[u8],
    ) -> Poll<std::io::Result<usize>> {
        let poll = Pin::new(&mut self.inner).poll_write(cx, buf);
        if let Poll::Ready(Ok(n)) = &poll {
            self.written.fetch_add(*n as u64, Ordering::Relaxed);
        }
        poll
    }

    fn poll_flush(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_flush(cx)
    }

    fn poll_shutdown(mut self: Pin<&mut Self>, cx: &mut Context<'_>) -> Poll<std::io::Result<()>> {
        Pin::new(&mut self.inner).poll_shutdown(cx)
    }
}

/// `512 B`, `12.3 KiB`, `4.0 MiB`, `1.2 GiB`.
pub fn bytes_text(n: u64) -> String {
    const UNITS: [&str; 4] = ["KiB", "MiB", "GiB", "TiB"];
    if n < 1024 {
        return format!("{n} B");
    }
    let mut value = n as f64 / 1024.0;
    let mut unit = 0;
    while value >= 1024.0 && unit < UNITS.len() - 1 {
        value /= 1024.0;
        unit += 1;
    }
    format!("{value:.1} {}", UNITS[unit])
}

/// Reads up to a newline into `buf`, keeping what came before a cancel:
/// `read_until` appends as it goes. False at the end of the stream.
pub(crate) async fn read_until_capped<R>(reader: &mut R, buf: &mut Vec<u8>) -> Result<bool, String>
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    loop {
        if buf.contains(&b'\n') {
            return Ok(true);
        }
        let room = LINE_MAX.saturating_sub(buf.len());
        if room == 0 {
            return Err("a line too long".to_string());
        }
        let n = (&mut *reader)
            .take(room as u64)
            .read_until(b'\n', buf)
            .await
            .map_err(|e| e.to_string())?;
        if n == 0 {
            return Ok(false);
        }
    }
}

/// The first line of `buf`, without its end, removed from `buf`.
pub(crate) fn take_line(buf: &mut Vec<u8>) -> String {
    let end = buf.iter().position(|&b| b == b'\n').unwrap_or(buf.len());
    let line: Vec<u8> = buf.drain(..(end + 1).min(buf.len())).collect();
    String::from_utf8_lossy(&line)
        .trim_end_matches(['\r', '\n'])
        .to_string()
}

pub(crate) async fn read_line<R>(reader: &mut R) -> Result<String, String>
where
    R: tokio::io::AsyncBufRead + Unpin,
{
    let mut buf = Vec::new();
    if !read_until_capped(reader, &mut buf).await? {
        return Err("the connection closed".to_string());
    }
    Ok(take_line(&mut buf))
}

// ---------------------------------------------------------------------------
// The waits

/// What Windows says that only it knows; a phone, its battery; a Linux
/// machine reads its own clock.
fn feed() -> Option<crate::host::Feed> {
    if crate::android::PHONE {
        return crate::android::battery().map(crate::android::Battery::feed);
    }
    cfg!(windows).then(|| crate::wsl::host_feed(None))
}

/// Days since 1970 on the PC's clock.
fn today(feed: Option<crate::host::Feed>, now: i64) -> i64 {
    (now + crate::lending::offset_secs(feed, now)).div_euclid(86_400)
}

/// The first reason a new stream waits, or None.
fn hold_now(
    settings: &Settings,
    worker_status: Option<&Path>,
    feed: Option<crate::host::Feed>,
    network: Option<&crate::android::Network>,
    now: i64,
    day_bytes: u64,
) -> Option<Hold> {
    if worker_status.is_some_and(|path| worker_paused(path, now)) {
        return Some(Hold {
            code: "WORKER_PAUSED".to_string(),
            detail: "the worker is paused".to_string(),
            resumes_at: None,
        });
    }
    if let Some(until) = settings.paused_until.filter(|until| *until > now) {
        return Some(Hold {
            code: PAUSED.to_string(),
            detail: format!("paused until {} (UTC)", crate::status::unix_to_iso(until)),
            resumes_at: Some(until),
        });
    }
    if let Some(network) = network.filter(|n| !n.allowed(settings.mobile_data)) {
        return Some(Hold {
            code: crate::android::NOT_ON_WIFI.to_string(),
            detail: network.why_held(),
            resumes_at: None,
        });
    }
    let hours = settings
        .lend_hours
        .as_deref()
        .and_then(|text| crate::lending::LendHours::parse(text).ok());
    if let Some(hold) = crate::lending::hold(
        hours.as_ref(),
        feed,
        now,
        crate::lending::Accepts {
            metered: settings.metered,
            presenting: settings.lend_on_presenting,
        },
    ) {
        return Some(hold);
    }
    match settings.max_day_bytes {
        Some(max) if day_bytes >= max => Some(Hold {
            code: DAILY_LIMIT.to_string(),
            detail: format!(
                "{} of the {} a day used; again at midnight",
                bytes_text(day_bytes),
                bytes_text(max)
            ),
            resumes_at: Some(now + crate::lending::secs_to_midnight(feed, now) as i64),
        }),
        _ => None,
    }
}

/// The worker's status file says it is paused, and is fresh. A server's
/// pause is not this PC's person stepping in: it is the operator's drain,
/// usually remote (`POST /v1/drain`), and nothing remote pauses internet
/// sharing; the connection of a server's machine is what carries its work
/// elsewhere while it takes none (0.3.1, docs/RECEITA-VM-CLIENTE.pt-BR.md).
fn worker_paused(path: &Path, now: i64) -> bool {
    std::fs::read_to_string(path)
        .ok()
        .and_then(|text| serde_json::from_str::<Value>(&text).ok())
        .is_some_and(|doc| {
            doc["state"] == "draining"
                && doc["limits"]["profile"] != crate::config::PROFILE_SERVER
                && !crate::status::is_stale(doc["updated_at"].as_str().unwrap_or(""), now)
        })
}

fn worker_status_path() -> Option<PathBuf> {
    if cfg!(windows) {
        Some(crate::wsl::data_dir().join("status.json"))
    } else {
        crate::config::Settings::history_path()
            .ok()
            .map(|history| crate::status::status_path(&history))
    }
}

// ---------------------------------------------------------------------------
// serve: the process

pub async fn serve(dir: &Path, background: bool) -> Result<ExitCode, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    let _lock = match crate::lock::acquire(&dir.join(LOCK_FILE)) {
        Ok(lock) => lock,
        // On a phone the boot script runs this until it ends well: another
        // one already running is the end it wants.
        Err(e) if crate::android::PHONE && e.starts_with(crate::lock::HELD) => {
            return Ok(ExitCode::SUCCESS)
        }
        Err(e) => return Err(e),
    };
    // 512 streams of two files each, and the idle connections.
    crate::relay::raise_open_files(2 * MAX_STREAMS as u64 + 2 * IDLE_CONNECTIONS as u64);
    let log = crate::wsl::Logger::open(&dir.join(LOG_FILE), !background).map_err(|e| e.0)?;
    // An unreadable file stops here, said, rather than reading as "off".
    let Some(first) = load_settings(dir)
        .map_err(|e| {
            log.raw(&format!("internet: {e}"));
            unreadable(&e)
        })?
        .filter(|s| s.enabled)
    else {
        log.raw("internet: off; nothing to do");
        return Ok(ExitCode::SUCCESS);
    };
    log.raw(&format!(
        "internet: {} starting; relay {}, id {}",
        env!("CARGO_PKG_VERSION"),
        first.relay,
        first.id
    ));
    let ending = log.clone();
    crate::alive::guard(move |text| ending.raw(&format!("internet: {text}")));
    let worker_status = worker_status_path();
    let now = crate::status::now_unix();
    // The totals, and the day's, go on from where the last run left them.
    let before = read_status(dir).filter(|s| s.id == first.id);
    let counting_since = before
        .as_ref()
        .map(|s| s.counting_since.clone())
        .unwrap_or_else(|| crate::status::unix_to_iso(now));
    let (base_received, base_sent) = before
        .as_ref()
        .map_or((0, 0), |s| (s.bytes_received, s.bytes_sent));
    let mut day = today(feed(), now);
    let mut day_start = (base_received + base_sent).saturating_sub(
        before
            .as_ref()
            .filter(|s| s.day == day)
            .map_or(0, |s| s.day_bytes),
    );
    let (settings_tx, settings_rx) = watch::channel(first.clone());
    // Only a phone reads its network: on a PC the network is the PC's.
    let mut network = crate::android::PHONE.then(crate::android::current);
    let first_hold = hold_now(
        &first,
        worker_status.as_deref(),
        feed(),
        network.as_ref(),
        now,
        base_received + base_sent - day_start,
    );
    let (hold_tx, hold_rx) = watch::channel(first_hold);
    let shared = Arc::new(Shared::default());

    let page = Page {
        dir: dir.to_path_buf(),
    };
    match tokio::net::TcpListener::bind(PAGE_LISTEN).await {
        Ok(listener) => {
            tokio::spawn(async move {
                let app = page.router();
                let _ = axum::serve(
                    listener,
                    app.into_make_service_with_connect_info::<SocketAddr>(),
                )
                .await;
            });
        }
        Err(e) => log.raw(&format!("internet: no page on {PAGE_LISTEN}: {e}")),
    }

    spawn_links(settings_rx, hold_rx, shared.clone(), Opts::default());

    let mut written: Option<(Status, std::time::Instant)> = None;
    let mut last_state = String::new();
    let mut unreadable_said = false;
    loop {
        tokio::time::sleep(TICK).await;
        let now = crate::status::now_unix();
        // A file that stops reading keeps the settings in use, said once:
        // it is not "off" (only `off` writes that), nor a new PC.
        let current = match load_settings(dir) {
            Ok(current) => {
                unreadable_said = false;
                current
            }
            Err(e) => {
                if !unreadable_said {
                    log.raw(&format!("internet: {e}; going on with the settings in use"));
                    unreadable_said = true;
                }
                Some(settings_tx.borrow().clone())
            }
        };
        let Some(current) = current.filter(|s| s.enabled) else {
            log.raw("internet: turned off; exiting");
            let _ = std::fs::remove_file(dir.join(STATUS_FILE));
            return Ok(ExitCode::SUCCESS);
        };
        if *settings_tx.borrow() != current {
            log.raw(&format!(
                "internet: settings changed; relay {}, id {}",
                current.relay, current.id
            ));
            // A new login or relay: what the old links said is not the
            // answer for the new one (`internet on --wait` reads it).
            if !settings_tx.borrow().same_link(&current) {
                *shared.connected_since.lock().unwrap() = None;
                *shared.refused.lock().unwrap() = None;
                *shared.last_error.lock().unwrap() = None;
            }
            settings_tx.send_replace(current.clone());
            written = None;
        }
        let (received, sent) = shared.bytes();
        let total = base_received + received + base_sent + sent;
        let feed = feed();
        if today(feed, now) != day {
            day = today(feed, now);
            day_start = total;
        }
        let day_bytes = total - day_start;
        if let Some(old) = network.take() {
            let new = crate::android::current();
            if new != old {
                log.raw(&format!(
                    "internet: network {} -> {}; dialing the relay again",
                    old.seen.text(),
                    new.seen.text()
                ));
                shared.network_changed();
            }
            network = Some(new);
        }
        let hold = hold_now(
            &current,
            worker_status.as_deref(),
            feed,
            network.as_ref(),
            now,
            day_bytes,
        );
        if *hold_tx.borrow() != hold {
            hold_tx.send_replace(hold.clone());
        }
        if shared.idle() == 0 && shared.streams.load(Ordering::Relaxed) == 0 {
            *shared.connected_since.lock().unwrap() = None;
        }
        let status = Status {
            version: env!("CARGO_PKG_VERSION").to_string(),
            pid: std::process::id(),
            state: state_of(&shared, &hold).to_string(),
            relay: current.relay.clone(),
            id: current.id.clone(),
            proxy_port: *shared.proxy_port.lock().unwrap(),
            idle: shared.idle(),
            streams: shared.streams.load(Ordering::Relaxed),
            bytes_received: base_received + received,
            bytes_sent: base_sent + sent,
            counting_since: counting_since.clone(),
            day,
            day_bytes,
            connected_since: shared
                .connected_since
                .lock()
                .unwrap()
                .map(crate::status::unix_to_iso),
            last_error: shared.last_error.lock().unwrap().clone(),
            hold,
            network: network.as_ref().map(|n| n.seen.clone()),
            battery: crate::android::PHONE
                .then(crate::android::battery)
                .flatten(),
            battery_unread: crate::android::PHONE
                .then(crate::android::battery_unread)
                .flatten()
                .map(str::to_string),
            updated_at: String::new(),
        };
        if status.state != last_state {
            let why = status
                .hold
                .as_ref()
                .map(|h| h.detail.clone())
                .or_else(|| status.last_error.clone())
                .unwrap_or_default();
            log.raw(&format!("internet: {} {why}", status.state));
            last_state = status.state.clone();
        }
        let due = written
            .as_ref()
            .is_none_or(|(old, at)| *old != status || at.elapsed() >= STATUS_EVERY);
        if due {
            let mut out = status.clone();
            out.updated_at = crate::status::unix_to_iso(now);
            if let Ok(bytes) = serde_json::to_vec_pretty(&out) {
                if let Err(e) = crate::status::write_atomic(&dir.join(STATUS_FILE), &bytes) {
                    log.raw(&format!("internet: status file: {e}"));
                }
            }
            written = Some((status, std::time::Instant::now()));
        }
    }
}

// ---------------------------------------------------------------------------
// Checks: `internet status`, and a line of each doctor

/// The lines of this mode, or none when it was never turned on here.
pub fn checks_if_configured() -> Vec<Check> {
    let dir = dir();
    match load_settings(&dir) {
        Ok(Some(settings)) => checks(
            &settings,
            read_status(&dir).as_ref(),
            crate::status::now_unix(),
        ),
        Ok(None) => Vec::new(),
        Err(e) => vec![unreadable_check(&e)],
    }
}

pub fn checks(settings: &Settings, status: Option<&Status>, now: i64) -> Vec<Check> {
    const NAME: &str = "internet";
    if !settings.enabled {
        return vec![check(NAME, true, "off")];
    }
    let fresh = status.filter(|s| {
        crate::status::iso_to_unix(&s.updated_at).is_some_and(|at| now - at <= STALE_SECS)
            && s.id == settings.id
    });
    let Some(status) = fresh else {
        return vec![check(
            NAME,
            false,
            format!(
                "on, but its process is not running (relay {})",
                settings.relay
            ),
        )
        .coded(NOT_RUNNING)];
    };
    let line = match status.state.as_str() {
        "connected" => check(
            NAME,
            true,
            format!(
                "connected to {} as {}: {} idle, {} open; {} received, {} sent",
                status.relay,
                status.id,
                status.idle,
                status.streams,
                bytes_text(status.bytes_received),
                bytes_text(status.bytes_sent)
            ),
        ),
        "waiting" => {
            let detail = status
                .hold
                .as_ref()
                .map_or(String::new(), |h| format!("{}: {}", h.code, h.detail));
            // A phone off Wi-Fi has a next step of its own.
            let code = match &status.hold {
                Some(hold) if hold.code == crate::android::NOT_ON_WIFI => {
                    crate::android::NOT_ON_WIFI
                }
                _ => WAITING,
            };
            soft(NAME, false, format!("waits: {detail}")).coded(code)
        }
        "refused" => check(
            NAME,
            false,
            status
                .last_error
                .clone()
                .unwrap_or_else(|| "the relay refused this PC".to_string()),
        )
        .coded(REFUSED),
        _ if status
            .last_error
            .as_deref()
            .is_some_and(|e| e.contains(crate::tls::CERTIFICATE_REFUSED)) =>
        {
            check(NAME, false, status.last_error.clone().unwrap_or_default())
                .coded(CERTIFICATE)
                .with(settings.relay.clone())
        }
        _ => check(
            NAME,
            false,
            status
                .last_error
                .clone()
                .unwrap_or_else(|| format!("connecting to {}", status.relay)),
        )
        .coded(RELAY_UNREACHABLE)
        .with(settings.relay.clone()),
    };
    let mut checks = vec![line];
    // A phone that reads no battery shares down to an empty one: said, so
    // the person knows the 60% wait is off, never a reason to hold.
    if let Some(code) = &status.battery_unread {
        let why = if code == crate::android::TERMUX_API_MISSING {
            "Termux:API is not installed"
        } else {
            "Termux:API did not answer"
        };
        checks.push(
            soft(
                "battery",
                false,
                format!("not read ({why}); new streams do not wait for a low battery"),
            )
            .coded(code),
        );
    }
    checks
}

/// `http://ID:SECRET@HOST:PORT` (`https://` with a relay of TLS), with the
/// relay's host and the proxy port it gave. `***` for the secret unless
/// `reveal`.
pub fn proxy_url(settings: &Settings, proxy_port: Option<u16>, reveal: bool) -> String {
    let host = settings
        .relay
        .rsplit_once(':')
        .map_or(settings.relay.as_str(), |(host, _)| host);
    let port = proxy_port.map_or("PROXY_PORT".to_string(), |p| p.to_string());
    let secret = if reveal {
        settings.secret.as_str()
    } else {
        crate::config::MASK
    };
    let scheme = if settings.relay_tls { "https" } else { "http" };
    format!("{scheme}://{}:{secret}@{host}:{port}", settings.id)
}

// ---------------------------------------------------------------------------
// CLI

pub fn usage() -> &'static str {
    "\
shutup-and-run internet on [--relay HOST:PORT [--tls [--pin SHA256]] | --discover URL | --join sars://...]
        [--login ID:PASSWORD | --id NAME] [--token TOKEN] [--hours \"mon-fri 19-07\"]
        [--max-day 5g] [--metered] [--lend-on-presenting] [--mobile-data] [--at-boot]
        [--wait SECONDS] [--json]
    lend this PC's internet connection to the operator's containers, through
    the relay the operator runs. No WSL, no Docker; a worker on this PC may
    run beside it. It starts now and at every logon (Windows: task
    shutup-and-run-internet; Linux: a systemd unit; Android, in Termux: a
    Termux:Boot script and termux-wake-lock). Turning it on here is
    the PC owner's consent. New connections wait while the worker or this
    mode is paused, outside --hours, on a battery under 60%, while the person
    presents (unless --lend-on-presenting, for a machine no one sits at),
    on a metered network unless --metered, and once the day's bytes
    reach --max-day, and on a phone while it is off Wi-Fi unless
    --mobile-data. One already open is never cut. --login takes the id and
    the password the operator chose (else they are made here). --token is
    what the operator's relay asks of every PC, when it asks. --discover
    asks the operator's URL (the poll URL serves) for the relay, the token
    and the login, once, with SHUTUP_AND_RUN_POLL_TOKEN as its bearer when
    set; a flag given wins. --join takes the relay, the login and the token
    in one line, sars://ID:PASSWORD@HOST:PORT?token=TOKEN, as the owner's
    monitor writes it (sars:// is TLS, sar:// plain TCP). --tls: the relay
    speaks TLS, its certificate checked against the authorities Mozilla
    trusts, or, with --pin, its SHA-256 (a self-signed one); never plain
    TCP instead. --at-boot (Windows, as an administrator): start at
    boot as SYSTEM, with no one logged on, for a machine that only lends
    (a virtual machine). With no relay given, the one already set: the
    id, the password, the token and TLS are kept, and the conditions are
    the ones given now (`internet on --lend-on-presenting`). --wait returns
    once connected, or exits 1 with the reason.
shutup-and-run internet pause [--for 1h] | resume
    new connections wait (30m, 2h, 1d, day; 1h when not given), or stop
    waiting. The page has the same buttons.
shutup-and-run internet off [--forget]
    stop, and remove the task or unit. --forget also deletes the id and the
    password, so the next `on` makes new ones.
shutup-and-run internet status [--json]
    on or off, connected or why not, bytes carried. Exit 1 when it is on and
    not working.
shutup-and-run internet credentials [--json | --env]
    the proxy address with its password, for the operator. --env prints it
    as HTTPS_PROXY and HTTP_PROXY, for a task's env.
shutup-and-run internet serve [--background]
    the process itself, which the task or the unit runs. Its page is
    http://127.0.0.1:8788/.
docs/INTERNET.md has the relay, the risks and a test."
}

pub async fn cli(args: &[String]) -> ExitCode {
    let (sub, rest) = match args.split_first() {
        Some((sub, rest)) => (sub.as_str(), rest),
        None => {
            eprintln!("{}", usage());
            return ExitCode::from(2);
        }
    };
    let dir = dir();
    let result = match sub {
        "on" => on_cli(&dir, rest).await,
        "off" => off_cli(&dir, rest),
        "pause" => pause_cli(&dir, true, rest),
        "resume" => pause_cli(&dir, false, rest),
        "status" => status_cli(&dir, rest),
        "credentials" => credentials_cli(&dir, rest),
        "serve" => match crate::wsl::parse_flags(rest, &[], &["--background"]) {
            Ok(flags) => serve(&dir, flags.has("--background")).await,
            Err(e) => Err(e.0),
        },
        "-h" | "--help" | "help" => {
            println!("{}", usage());
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("{}", usage());
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("shutup-and-run internet: {e}");
            eprintln!("hint: {}", crate::hints::hint("FAILED"));
            ExitCode::from(1)
        }
    }
}

fn print(json_out: bool, value: Value, text: String) {
    if json_out {
        println!("{value}");
    } else {
        println!("{text}");
    }
}

/// What the operator's URL answers `internet on --discover`: where its
/// relay is, and what this PC sends it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Discovered {
    pub relay: String,
    pub token: Option<String>,
    pub login: Option<(String, String)>,
    /// The relay speaks TLS.
    pub tls: bool,
    /// The SHA-256 of its certificate, for a self-signed one.
    pub pin: Option<String>,
}

/// A pin as `--pin`, a discovery answer or an invitation gives it: 64 hex
/// digits, with or without colons. Only with TLS.
fn parse_pin(text: &str, tls: bool) -> Result<String, String> {
    if !tls {
        return Err("a pin is for a relay of TLS (sars://, --tls)".to_string());
    }
    crate::monitor::normalize_fingerprint(text)
        .ok_or_else(|| "a pin is the SHA-256 of the relay's certificate, 64 hex digits".to_string())
}

/// The body of `internet on --discover`: who asks and that it lends its
/// internet connection. `"lend": "internet"` is what tells it from a poll.
pub(crate) fn discovery_body() -> Value {
    json!({
        "worker": pc_name(),
        "os": if cfg!(windows) {
            "windows"
        } else if crate::android::PHONE {
            "android"
        } else {
            "linux"
        },
        "arch": std::env::consts::ARCH,
        "version": env!("CARGO_PKG_VERSION"),
        "lend": "internet",
    })
}

/// The answer, checked as `on` checks its flags. A message never repeats
/// the token or the password.
pub(crate) fn parse_discovery(bytes: &[u8]) -> Result<Discovered, String> {
    let value: Value =
        serde_json::from_slice(bytes).map_err(|_| "the answer is not JSON".to_string())?;
    let field = |name: &str| value.get(name).and_then(Value::as_str);
    let relay = field("relay").ok_or("the answer has no \"relay\"")?;
    if !valid_target(relay) {
        return Err("\"relay\" is not HOST:PORT".to_string());
    }
    let token = match field("token") {
        Some(token) if valid_word(token, 8..=256) => Some(token.to_string()),
        Some(_) => return Err("\"token\": 8 to 256 letters, digits, '-', '_' or '.'".to_string()),
        None => None,
    };
    let login = match field("login") {
        Some(login) => Some(parse_login(login).map_err(|_| {
            "\"login\": ID:PASSWORD, the id 1 to 64 and the password 16 to 128 letters, digits, '-', '_' or '.'".to_string()
        })?),
        None => None,
    };
    let tls = match value.get("tls") {
        None => false,
        Some(tls) => tls.as_bool().ok_or("\"tls\": true or false")?,
    };
    let pin = match field("pin") {
        Some(pin) => Some(parse_pin(pin, tls).map_err(|e| format!("\"pin\": {e}"))?),
        None => None,
    };
    Ok(Discovered {
        relay: relay.to_string(),
        token,
        login,
        tls,
        pin,
    })
}

/// `internet on --discover URL`: one POST to the operator's URL (the poll
/// URL serves), with SHUTUP_AND_RUN_POLL_TOKEN as the bearer when it is set.
/// The person turned it on here; the answer only says where to.
async fn discover(url: &str) -> Result<Discovered, String> {
    let shown = crate::config::mask_query(url);
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(format!("--discover {shown}: an http:// or https:// URL"));
    }
    let client = crate::poll::client()?;
    let mut request = client.post(url).json(&discovery_body());
    if let Some(token) = std::env::var("SHUTUP_AND_RUN_POLL_TOKEN")
        .ok()
        .filter(|t| !t.is_empty())
    {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.map_err(|e| {
        format!(
            "--discover {shown}: {}",
            crate::config::mask_query(&e.to_string())
        )
    })?;
    let status = response.status();
    let bytes = response
        .bytes()
        .await
        .map_err(|e| format!("--discover {shown}: {e}"))?;
    if status != reqwest::StatusCode::OK || bytes.iter().all(u8::is_ascii_whitespace) {
        return Err(format!(
            "--discover {shown}: answered {status} with no relay for this PC"
        ));
    }
    parse_discovery(&bytes).map_err(|e| format!("--discover {shown}: {e}"))
}

/// This PC's name, as the poll body's `worker` says it.
fn pc_name() -> String {
    ["COMPUTERNAME", "HOSTNAME"]
        .iter()
        .find_map(|key| std::env::var(key).ok())
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|name| name.trim().chars().take(64).collect::<String>())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| unnamed().to_string())
}

/// The name of a machine that has none: Android has no `/etc/hostname`.
fn unnamed() -> &'static str {
    if crate::android::PHONE {
        "phone"
    } else {
        "pc"
    }
}

/// `--login ID:PASSWORD`: what the operator's backend chose for this PC.
/// The message never repeats the value: it carries the password.
fn parse_login(text: &str) -> Result<(String, String), String> {
    match text.split_once(':') {
        Some((id, secret)) if valid_word(id, 1..=64) && valid_word(secret, 16..=128) => {
            Ok((id.to_string(), secret.to_string()))
        }
        _ => Err("--login ID:PASSWORD: the id 1 to 64 and the password 16 to 128 letters, digits, '-', '_' or '.'".to_string()),
    }
}

/// `--join sars://ID:PASSWORD@HOST:PORT?token=TOKEN`: the relay, the login
/// and the token in one line, as the owner's monitor writes it for a new
/// PC. `sars://` is TLS (with `&pin=SHA256` for a self-signed certificate),
/// `sar://` plain TCP. The message never repeats the value: it carries the
/// password.
pub(crate) fn parse_join(text: &str) -> Result<Discovered, String> {
    let bad = || {
        "--join: not an invitation; it looks like sars://ID:PASSWORD@HOST:PORT?token=TOKEN, as the monitor gave it"
            .to_string()
    };
    let text = text.trim();
    let (tls, rest) = match (text.strip_prefix("sars://"), text.strip_prefix("sar://")) {
        (Some(rest), _) => (true, rest),
        (None, Some(rest)) => (false, rest),
        _ => return Err(bad()),
    };
    let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (mut token, mut pin) = (None, None);
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        match pair.split_once('=') {
            Some(("token", value)) if token.is_none() => token = Some(value.to_string()),
            Some(("pin", value)) if pin.is_none() => {
                pin = Some(parse_pin(value, tls).map_err(|e| format!("--join: {e}"))?)
            }
            _ => return Err(bad()),
        }
    }
    // `sar://HOST:PORT` alone is a relay's public invitation (0.2.44): the
    // PC makes its own login, and the operator approves it in the monitor.
    let (login, relay) = match rest.rsplit_once('@') {
        Some((login, relay)) => (Some(login), relay),
        None => (None, rest),
    };
    let relay = relay.trim_end_matches('/');
    if !valid_target(relay) || token.as_deref().is_some_and(|t| !valid_word(t, 8..=256)) {
        return Err(bad());
    }
    let login = match login {
        Some(login) => Some(parse_login(login).map_err(|_| bad())?),
        None => None,
    };
    Ok(Discovered {
        relay: relay.to_string(),
        token,
        login,
        tls,
        pin,
    })
}

async fn on_cli(dir: &Path, args: &[String]) -> Result<ExitCode, String> {
    let flags = crate::wsl::parse_flags(
        args,
        &[
            "--relay",
            "--discover",
            "--join",
            "--id",
            "--login",
            "--hours",
            "--max-day",
            "--token",
            "--wait",
            "--pin",
        ],
        &[
            "--metered",
            "--lend-on-presenting",
            "--mobile-data",
            "--at-boot",
            "--json",
            "--tls",
        ],
    )
    .map_err(|e| e.0)?;
    if flags.has("--mobile-data") && !crate::android::PHONE {
        return Err("--mobile-data is for a phone; on a PC, --metered".to_string());
    }
    if flags.has("--at-boot") && !cfg!(windows) {
        return Err(
            "--at-boot is for Windows: on Linux the unit, and on a phone Termux:Boot, already start at boot"
                .to_string(),
        );
    }
    if flags.get("--join").is_some()
        && ([
            "--relay",
            "--discover",
            "--login",
            "--id",
            "--token",
            "--pin",
        ]
        .iter()
        .any(|flag| flags.get(flag).is_some())
            || flags.has("--tls"))
    {
        return Err(
            "--join already has the relay, the login and the token: give it alone".to_string(),
        );
    }
    // An unreadable file holds this PC's id and password: never made again
    // over it, which would turn the PC into a new one without a word.
    let old = load_settings(dir).map_err(|e| unreadable(&e))?;
    let discovered = match (
        flags.get("--relay"),
        flags.get("--discover"),
        flags.get("--join"),
    ) {
        (Some(_), Some(_), _) => return Err("--relay or --discover, not both".to_string()),
        // Again on the relay already set, to change a condition: the
        // same PC, with the same password.
        (None, None, None)
            if old.is_none() || flags.has("--tls") || flags.get("--pin").is_some() =>
        {
            eprintln!("{}", usage());
            return Ok(ExitCode::from(2));
        }
        (None, None, None) => None,
        (_, _, Some(code)) => Some(parse_join(code)?),
        (_, Some(url), None) => Some(discover(url).await?),
        (Some(_), None, None) => None,
    };
    let relay = match (&discovered, flags.get("--relay"), &old) {
        (Some(found), _, _) => found.relay.clone(),
        (None, Some(relay), _) if valid_target(relay) => relay.to_string(),
        (None, None, Some(old)) => old.relay.clone(),
        (None, relay, _) => return Err(format!("--relay {}: give HOST:PORT", relay.unwrap_or(""))),
    };
    let relay = relay.as_str();
    // A flag wins over what the URL said.
    let login = match flags.get("--login") {
        Some(text) => Some(parse_login(text)?),
        None => discovered.as_ref().and_then(|d| d.login.clone()),
    };
    let id = match (&login, flags.get("--id")) {
        (Some(_), Some(_)) => {
            return Err("--login already names the id: leave out --id".to_string())
        }
        (Some((id, _)), None) => id.clone(),
        (None, Some(id)) if valid_word(id, 1..=64) => id.to_string(),
        (None, Some(id)) => {
            return Err(format!(
                "--id {id}: 1 to 64 letters, digits, '-', '_' or '.'"
            ))
        }
        (None, None) => old.as_ref().map_or_else(default_id, |o| o.id.clone()),
    };
    let hours = match flags.get("--hours") {
        Some(text) => {
            crate::lending::LendHours::parse(text).map_err(|e| format!("--hours: {e}"))?;
            Some(text.to_string())
        }
        None => None,
    };
    let max_day_bytes = match flags.get("--max-day") {
        Some(text) => match crate::bytesize::parse_qty(text) {
            Ok(n) if n > 0 => Some(n as u64),
            _ => return Err(format!("--max-day {text}: a size like 2g or 500m")),
        },
        None => None,
    };
    let wait = match flags.get("--wait") {
        Some(text) => match text.parse::<u64>() {
            Ok(secs) if (1..=600).contains(&secs) => Some(secs),
            _ => return Err(format!("--wait {text}: seconds, 1 to 600")),
        },
        None => None,
    };
    // Kept from the last `on` unless given: changing the hours must not
    // drop the relay's token.
    let relay_token = match flags.get("--token") {
        Some(token) if valid_word(token, 8..=256) => Some(token.to_string()),
        Some(_) => return Err("--token: 8 to 256 letters, digits, '-', '_' or '.'".to_string()),
        None => discovered
            .as_ref()
            .and_then(|d| d.token.clone())
            .or_else(|| old.as_ref().and_then(|o| o.relay_token.clone())),
    };
    // TLS from the invitation, the answer or --tls; and kept for the same
    // relay, so that `on --hours` never dials it in the clear again.
    let kept = old
        .as_ref()
        .filter(|o| o.relay == relay && o.relay_tls && discovered.is_none());
    let relay_tls =
        flags.has("--tls") || discovered.as_ref().is_some_and(|d| d.tls) || kept.is_some();
    let relay_pin = match flags.get("--pin") {
        Some(pin) => Some(parse_pin(pin, relay_tls).map_err(|e| format!("--pin: {e}"))?),
        None => discovered
            .as_ref()
            .and_then(|d| d.pin.clone())
            .or_else(|| kept.and_then(|o| o.relay_pin.clone())),
    };
    let since = crate::status::now_unix();
    let settings = Settings {
        enabled: true,
        relay: relay.to_string(),
        id,
        secret: match login {
            Some((_, secret)) => secret,
            None => old
                .as_ref()
                .map_or_else(crate::launcher::random_id, |o| o.secret.clone()),
        },
        lend_hours: hours,
        metered: flags.has("--metered"),
        lend_on_presenting: flags.has("--lend-on-presenting"),
        mobile_data: flags.has("--mobile-data"),
        max_day_bytes,
        relay_token,
        relay_tls,
        relay_pin,
        consent_at: crate::status::unix_to_iso(since),
        paused_until: None,
        // Kept while it stays on: `on --hours` must not move it to a logon.
        at_boot: flags.has("--at-boot") || old.as_ref().is_some_and(|o| o.enabled && o.at_boot),
    };
    let same_link = old
        .as_ref()
        .is_some_and(|o| o.enabled && o.same_link(&settings));
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    write_settings(dir, &settings).map_err(|e| format!("{}: {e}", dir.join(FILE).display()))?;
    let started = start_process(dir, settings.at_boot)?;
    let mut value = json!({"ok": true, "enabled": true, "relay": settings.relay,
                           "id": settings.id, "started": started});
    let mut text = format!(
        "internet sharing is on: relay {}, id {}\n{started}",
        settings.relay, settings.id
    );
    let mut code = ExitCode::SUCCESS;
    if let Some(secs) = wait {
        let status = wait_settled(dir, &settings, since, same_link, secs);
        let connected = status.as_ref().is_some_and(|s| s.state == "connected");
        let mut lines = checks(
            &settings,
            status.as_ref().or(read_status(dir).as_ref()),
            crate::status::now_unix(),
        );
        if !connected && lines.iter().all(|c| c.ok) {
            lines = vec![check(
                "internet",
                false,
                format!("not connected to {} within {secs}s", settings.relay),
            )
            .coded(RELAY_UNREACHABLE)
            .with(settings.relay.clone())];
        }
        let port = status.as_ref().and_then(|s| s.proxy_port);
        value["connected"] = json!(connected);
        value["state"] = json!(status.as_ref().map(|s| s.state.clone()));
        value["proxy"] = json!(proxy_url(&settings, port, false));
        value["checks"] = crate::cli::checks_json(&lines);
        let (report, _) = crate::cli::report(&lines);
        text.push('\n');
        text.push_str(report.trim_end());
        if !connected {
            value["ok"] = json!(false);
            if let Some(bad) = lines.iter().find(|c| !c.ok) {
                value["code"] = json!(bad.code());
                value["error"] = json!(bad.detail);
            }
            crate::hints::attach(&mut value, 1);
            code = ExitCode::from(1);
        }
    } else {
        value["proxy"] = json!(proxy_url(&settings, None, false));
    }
    text.push_str(
        "\ngive the operator the proxy address with its password: `shutup-and-run internet credentials`\n\
         status: `shutup-and-run internet status`, or http://127.0.0.1:8788/",
    );
    print(flags.has("--json"), value, text);
    Ok(code)
}

/// `on --wait`: the first status the process wrote after `since` that is an
/// answer: connected (for a new login or relay, through a connection made
/// after `since`), refused or waiting. None when `secs` pass first.
fn wait_settled(
    dir: &Path,
    settings: &Settings,
    since: i64,
    same_link: bool,
    secs: u64,
) -> Option<Status> {
    let deadline = std::time::Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(status) = read_status(dir).filter(|s| settled(s, settings, since, same_link)) {
            return Some(status);
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

fn settled(status: &Status, settings: &Settings, since: i64, same_link: bool) -> bool {
    let after = |iso: Option<&str>| {
        iso.and_then(crate::status::iso_to_unix)
            .is_some_and(|at| at >= since)
    };
    let fresh = after(Some(&status.updated_at))
        && status.id == settings.id
        && status.relay == settings.relay;
    fresh
        && match status.state.as_str() {
            "connected" => same_link || after(status.connected_since.as_deref()),
            "refused" | "waiting" => true,
            _ => false,
        }
}

/// `internet pause [--for 1h]` and `internet resume`: new streams wait, or
/// stop waiting. One already open goes on either way.
fn pause_cli(dir: &Path, pause: bool, args: &[String]) -> Result<ExitCode, String> {
    let flags = crate::wsl::parse_flags(args, &["--for"], &["--json"]).map_err(|e| e.0)?;
    if !pause && flags.get("--for").is_some() {
        return Err("--for is for pause, not resume".to_string());
    }
    let now = crate::status::now_unix();
    let until = if pause {
        let span = flags.get("--for").unwrap_or("1h");
        let offset = crate::lending::offset_secs(feed(), now);
        let secs = crate::cli::pause_secs("--for", span, offset, now).ok_or(
            "--for takes a time from 1m to 7d, or day for the rest of the day: 30m, 2h, 1d, day",
        )?;
        Some(now + secs as i64)
    } else {
        None
    };
    let text = set_pause(dir, until)?;
    print(
        flags.has("--json"),
        json!({"ok": true, "paused_until": until.map(crate::status::unix_to_iso)}),
        text,
    );
    Ok(ExitCode::SUCCESS)
}

/// Writes the pause (None ends it) and says what happens, in one line.
fn set_pause(dir: &Path, until: Option<i64>) -> Result<String, String> {
    let Some(mut settings) = load_settings(dir)
        .map_err(|e| unreadable(&e))?
        .filter(|s| s.enabled)
    else {
        return Err("internet sharing is off here: nothing to pause".to_string());
    };
    settings.paused_until = until;
    write_settings(dir, &settings).map_err(|e| format!("{}: {e}", dir.join(FILE).display()))?;
    Ok(match until {
        Some(until) => format!(
            "internet sharing paused until {} (UTC); connections already open go on",
            crate::status::unix_to_iso(until)
        ),
        None => "internet sharing resumed".to_string(),
    })
}

/// For `shutup-and-run status`: this mode's JSON, its line, and whether it
/// works. None when it was never turned on here.
pub fn summary() -> Option<(Value, String, bool)> {
    let dir = dir();
    let settings = match load_settings(&dir) {
        Ok(settings) => settings?,
        Err(e) => {
            let line = unreadable_check(&e);
            let value = json!({"enabled": null, "code": SETTINGS_UNREADABLE, "detail": e});
            return Some((value, format!("internet: {}", line.detail), false));
        }
    };
    let (value, _, code) = status_out(
        Some(&settings),
        read_status(&dir).as_ref(),
        crate::status::now_unix(),
    );
    let line = checks(
        &settings,
        read_status(&dir).as_ref(),
        crate::status::now_unix(),
    )
    .first()
    .map_or_else(String::new, |c| {
        if c.ok {
            c.detail.clone()
        } else {
            format!("{} ({})", c.detail, c.code())
        }
    });
    Some((value, line, code == 0))
}

/// Turns it off and removes the task or unit; with `forget`, also every
/// file of this mode. What it did, a line each.
pub fn off(dir: &Path, forget: bool) -> Result<Vec<String>, String> {
    let mut text = vec!["internet sharing is off".to_string()];
    match load_settings(dir) {
        Ok(Some(mut settings)) => {
            settings.enabled = false;
            write_settings(dir, &settings).map_err(|e| e.to_string())?;
        }
        Ok(None) => {}
        // Stopping needs nothing of it; the file stays for the person to
        // look at, unless `--forget` removes it below.
        Err(e) if !forget => text.push(format!("{e}: left as it is")),
        Err(_) => {}
    }
    text.push(stop_process());
    if forget {
        for file in [FILE, STATUS_FILE, LOG_FILE, LOCK_FILE] {
            let _ = std::fs::remove_file(dir.join(file));
        }
        let _ = std::fs::remove_file(dir.join(LOG_FILE).with_extension("log.1"));
        text.push("deleted the id, the password, the status and the log".to_string());
    }
    Ok(text)
}

/// `wsl uninstall`: nothing of this mode stays behind either.
pub fn remove_if_installed() -> Vec<String> {
    let dir = dir();
    if !dir.join(FILE).exists() {
        return Vec::new();
    }
    off(&dir, true).unwrap_or_else(|e| vec![format!("internet sharing: {e}")])
}

fn off_cli(dir: &Path, args: &[String]) -> Result<ExitCode, String> {
    let flags = crate::wsl::parse_flags(args, &[], &["--forget", "--json"]).map_err(|e| e.0)?;
    let text = off(dir, flags.has("--forget"))?;
    print(
        flags.has("--json"),
        json!({"ok": true, "enabled": false, "forgot": flags.has("--forget")}),
        text.join("\n"),
    );
    Ok(ExitCode::SUCCESS)
}

fn status_cli(dir: &Path, args: &[String]) -> Result<ExitCode, String> {
    let flags = crate::wsl::parse_flags(args, &[], &["--json"]).map_err(|e| e.0)?;
    let settings = match load_settings(dir) {
        Ok(settings) => settings,
        Err(e) => {
            let line = unreadable_check(&e);
            let value = json!({
                "enabled": null,
                "code": SETTINGS_UNREADABLE,
                "detail": e,
                "hint": crate::hints::hint(SETTINGS_UNREADABLE),
            });
            print(
                flags.has("--json"),
                value,
                format!("internet: {}", line.detail),
            );
            return Ok(ExitCode::from(1));
        }
    };
    let (value, text, code) = status_out(
        settings.as_ref(),
        read_status(dir).as_ref(),
        crate::status::now_unix(),
    );
    print(flags.has("--json"), value, text);
    Ok(ExitCode::from(code))
}

pub fn status_out(
    settings: Option<&Settings>,
    status: Option<&Status>,
    now: i64,
) -> (Value, String, u8) {
    let Some(settings) = settings else {
        return (
            json!({"ok": true, "enabled": false, "checks": []}),
            "internet sharing: off (never turned on here)".to_string(),
            0,
        );
    };
    let checks = checks(settings, status, now);
    let (report, healthy) = crate::cli::report(&checks);
    let mut text = report.trim_end().to_string();
    let port = status.and_then(|s| s.proxy_port);
    if settings.enabled {
        text.push_str(&format!(
            "\nproxy for the operator: {} (`shutup-and-run internet credentials` shows the password)",
            proxy_url(settings, port, false)
        ));
        if let Some(seen) = status.and_then(|s| s.network.as_ref()) {
            text.push_str(&format!(
                "\nnetwork: {}; {}",
                seen.text(),
                if settings.mobile_data {
                    "shares on mobile data too"
                } else {
                    "shares only on Wi-Fi"
                }
            ));
        }
        if let Some(battery) = status.and_then(|s| s.battery) {
            text.push_str(&format!(
                "\nbattery: {}; below {}% on its battery, new streams wait",
                battery.text(),
                crate::lending::BATTERY_MIN_PERCENT
            ));
        }
        if let Some(hours) = &settings.lend_hours {
            text.push_str(&format!("\nhours: {hours}"));
        }
        if let Some(max) = settings.max_day_bytes {
            let used = status.map_or(0, |s| s.day_bytes);
            text.push_str(&format!(
                "\ntoday: {} of {} a day",
                bytes_text(used),
                bytes_text(max)
            ));
        }
    }
    let mut value = json!({
        "ok": healthy,
        "enabled": settings.enabled,
        "relay": settings.relay,
        "id": settings.id,
        "proxy": proxy_url(settings, port, false),
        "lend_hours": settings.lend_hours,
        "metered": settings.metered,
        "lend_on_presenting": settings.lend_on_presenting,
        "max_day_bytes": settings.max_day_bytes,
        "relay_token": settings.relay_token.is_some(),
        "consent_at": settings.consent_at,
        "status": status,
        "checks": crate::cli::checks_json(&checks),
    });
    if crate::android::PHONE {
        value["mobile_data"] = json!(settings.mobile_data);
    }
    (value, text, if healthy { 0 } else { 1 })
}

fn credentials_cli(dir: &Path, args: &[String]) -> Result<ExitCode, String> {
    let flags = crate::wsl::parse_flags(args, &[], &["--json", "--env"]).map_err(|e| e.0)?;
    let Some(settings) = load_settings(dir).map_err(|e| unreadable(&e))? else {
        return Err("internet sharing was never turned on here: `shutup-and-run internet on --relay HOST:PORT`".to_string());
    };
    let port = read_status(dir).and_then(|s| s.proxy_port);
    let url = proxy_url(&settings, port, true);
    if flags.has("--env") {
        // For a task's `env`: most HTTP libraries read these by themselves.
        println!("HTTPS_PROXY={url}\nHTTP_PROXY={url}");
        return Ok(ExitCode::SUCCESS);
    }
    print(
        flags.has("--json"),
        json!({"ok": true, "id": settings.id, "password": settings.secret, "proxy": url}),
        format!(
            "user: {}\npassword: {}\nproxy: {url}",
            settings.id, settings.secret
        ),
    );
    Ok(ExitCode::SUCCESS)
}

/// Starts `internet serve` now and at every logon or boot. What it did, in
/// one line (a few on a phone).
fn start_process(dir: &Path, at_boot: bool) -> Result<String, String> {
    if crate::android::PHONE {
        return android_start(dir);
    }
    if cfg!(windows) {
        let data = crate::wsl::data_dir();
        std::fs::create_dir_all(&data).map_err(|e| format!("{}: {e}", data.display()))?;
        let exe = crate::wsl::install_exe_copy(&data).map_err(|e| e.0)?;
        if at_boot {
            crate::wsl::register_boot_task(&exe, TASK_NAME, "internet serve --background")
                .map_err(|e| e.0)?;
            return Ok(format!(
                "started; task {TASK_NAME} starts it at every boot, as SYSTEM, with no one logged on"
            ));
        }
        crate::wsl::register_named_task(&exe, TASK_NAME, "internet serve --background")
            .map_err(|e| e.0)?;
        return Ok(format!(
            "started; task {TASK_NAME} starts it at every logon"
        ));
    }
    if !Path::new("/run/systemd/system").exists() {
        return Ok("no systemd here: keep `shutup-and-run internet serve` running; `internet status` says `connected` a few seconds after it starts".to_string());
    }
    let exe = std::env::current_exe().map_err(|e| format!("current exe: {e}"))?;
    std::fs::write(UNIT_PATH, unit_text(&exe)).map_err(|e| format!("{UNIT_PATH}: {e}"))?;
    for args in [
        &["daemon-reload"][..],
        &["enable", "--now", "shutup-and-run-internet"][..],
    ] {
        let out = std::process::Command::new("systemctl")
            .args(args)
            .output()
            .map_err(|e| format!("systemctl: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "systemctl {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
    }
    Ok("started; systemd unit shutup-and-run-internet starts it at boot".to_string())
}

/// A phone: the process of another version (the binary was just updated)
/// is stopped, then the boot script is written and run unless the process
/// still runs. The lock is free only when no `internet serve` runs.
fn android_start(dir: &Path) -> Result<String, String> {
    let free = || crate::lock::acquire(&dir.join(LOCK_FILE)).is_ok();
    let mut lines = Vec::new();
    let now = crate::status::now_unix();
    let old = read_status(dir).filter(|s| {
        s.version != env!("CARGO_PKG_VERSION")
            && s.pid > 1
            && crate::status::iso_to_unix(&s.updated_at).is_some_and(|at| now - at <= STALE_SECS)
    });
    if let Some(old) = old.filter(|_| !free()) {
        crate::android::terminate(old.pid);
        for _ in 0..50 {
            if free() {
                // What it last wrote is not the new process's: `--wait`
                // would read it as the answer, connected, in that second.
                let _ = std::fs::remove_file(dir.join(STATUS_FILE));
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        lines.push(format!(
            "stopped {} (pid {}) to start {}",
            old.version,
            old.pid,
            env!("CARGO_PKG_VERSION")
        ));
    }
    lines.push(crate::android::start(!free())?);
    Ok(lines.join("\n"))
}

fn stop_process() -> String {
    if cfg!(windows) {
        return crate::wsl::remove_named_task(TASK_NAME);
    }
    if crate::android::PHONE {
        return crate::android::stop();
    }
    if !Path::new(UNIT_PATH).exists() {
        return "a running `internet serve` stops within 5 seconds".to_string();
    }
    let _ = std::process::Command::new("systemctl")
        .args(["disable", "--now", "shutup-and-run-internet"])
        .output();
    let _ = std::fs::remove_file(UNIT_PATH);
    let _ = std::process::Command::new("systemctl")
        .arg("daemon-reload")
        .output();
    "removed systemd unit shutup-and-run-internet".to_string()
}

pub(crate) fn unit_text(exe: &Path) -> String {
    format!(
        "[Unit]\n\
         Description=shutup-and-run: lend this machine's internet connection\n\
         After=network-online.target\n\
         Wants=network-online.target\n\n\
         [Service]\n\
         ExecStart={} internet serve\n\
         Restart=on-failure\n\
         LimitNOFILE=65536\n\
         RestartSec=5\n\n\
         [Install]\n\
         WantedBy=multi-user.target\n",
        exe.display()
    )
}

// ---------------------------------------------------------------------------
// The page: read-only, loopback only

#[derive(Clone)]
struct Page {
    dir: PathBuf,
}

impl Page {
    fn router(self) -> axum::Router {
        use axum::routing::{get, post};
        // `local_only` answers only this machine, and a POST only from this
        // page's own origin.
        axum::Router::new()
            .route("/", get(page))
            .route("/pause", post(page_pause))
            .route("/resume", post(page_resume))
            .route("/off", post(page_off))
            .layer(axum::middleware::from_fn(crate::status::local_only))
            .with_state(self)
    }
}

/// The page's buttons: one hour, as `internet pause` does by default.
async fn page_pause(
    axum::extract::State(page): axum::extract::State<Page>,
) -> axum::response::Response {
    let until = crate::status::now_unix() + 3600;
    back_to_page(set_pause(&page.dir, Some(until)))
}

async fn page_resume(
    axum::extract::State(page): axum::extract::State<Page>,
) -> axum::response::Response {
    back_to_page(set_pause(&page.dir, None))
}

fn back_to_page(result: Result<String, String>) -> axum::response::Response {
    use axum::response::IntoResponse;
    match result {
        Ok(_) => axum::response::Redirect::to("/").into_response(),
        Err(e) => (axum::http::StatusCode::CONFLICT, e).into_response(),
    }
}

async fn page_off(
    axum::extract::State(page): axum::extract::State<Page>,
) -> axum::response::Response {
    use axum::response::IntoResponse;
    let pt = crate::hints::lang() == crate::hints::Lang::Pt;
    let dir = page.dir.clone();
    match tokio::task::spawn_blocking(move || off_from_inside(&dir)).await {
        Ok(Ok(())) => axum::response::Html(format!(
            "<!doctype html><meta charset=\"utf-8\"><title>shutup-and-run</title>\
             <p>{}</p>",
            if pt {
                "Compartilhamento desligado. Esta página fecha em alguns segundos. Para ligar de novo: <code>shutup-and-run internet on --relay HOST:PORTA</code>"
            } else {
                "Internet sharing is off. This page goes away in a few seconds. To turn it on again: <code>shutup-and-run internet on --relay HOST:PORT</code>"
            }
        ))
        .into_response(),
        Ok(Err(e)) => (axum::http::StatusCode::CONFLICT, e).into_response(),
        Err(e) => (axum::http::StatusCode::INTERNAL_SERVER_ERROR, e.to_string()).into_response(),
    }
}

/// `internet off` from inside the process it stops: the task or the unit
/// goes without ending this process, which sees the file and exits at its
/// next tick, with nothing to restart it.
fn off_from_inside(dir: &Path) -> Result<(), String> {
    let Some(mut settings) = load_settings(dir)
        .map_err(|e| unreadable(&e))?
        .filter(|s| s.enabled)
    else {
        return Err("internet sharing is already off".to_string());
    };
    settings.enabled = false;
    write_settings(dir, &settings).map_err(|e| format!("{}: {e}", dir.join(FILE).display()))?;
    if cfg!(windows) {
        crate::wsl::delete_named_task(TASK_NAME);
    } else if crate::android::PHONE {
        crate::android::stop();
    } else if Path::new(UNIT_PATH).exists() {
        let _ = std::process::Command::new("systemctl")
            .args(["disable", "shutup-and-run-internet"])
            .output();
        let _ = std::fs::remove_file(UNIT_PATH);
        let _ = std::process::Command::new("systemctl")
            .arg("daemon-reload")
            .output();
    }
    Ok(())
}

async fn page(
    axum::extract::State(page): axum::extract::State<Page>,
) -> axum::response::Html<String> {
    let pt = crate::hints::lang() == crate::hints::Lang::Pt;
    axum::response::Html(render(
        read_settings(&page.dir).as_ref(),
        read_status(&page.dir).as_ref(),
        crate::status::now_unix(),
        pt,
    ))
}

fn esc(text: &str) -> String {
    text.replace('&', "&amp;")
        .replace('<', "&lt;")
        .replace('>', "&gt;")
        .replace('"', "&quot;")
}

pub(crate) fn render(
    settings: Option<&Settings>,
    status: Option<&Status>,
    now: i64,
    pt: bool,
) -> String {
    let t = |en: &'static str, pt_text: &'static str| if pt { pt_text } else { en };
    let mut body = String::new();
    match settings {
        None => body.push_str(&format!(
            "<p>{}</p>",
            t(
                "Off. To turn it on: <code>shutup-and-run internet on --relay HOST:PORT</code>",
                "Desligado. Para ligar: <code>shutup-and-run internet on --relay HOST:PORTA</code>"
            )
        )),
        Some(settings) => {
            for c in checks(settings, status, now) {
                let mark = if c.ok { "ok" } else { "!" };
                body.push_str(&format!(
                    "<p class=\"{}\"><b>{mark}</b> {}</p>",
                    if c.ok { "ok" } else { "bad" },
                    esc(&c.detail)
                ));
                if !c.ok {
                    body.push_str(&format!("<p class=\"hint\">{}</p>", esc(&c.hint())));
                }
            }
            if settings.enabled {
                let port = status.and_then(|s| s.proxy_port);
                body.push_str(&format!(
                    "<table>\
                     <tr><th>{}</th><td><code>{}</code></td></tr>\
                     <tr><th>{}</th><td><code>{}</code></td></tr>\
                     <tr><th>{}</th><td><details><summary>{}</summary><code>{}</code></details></td></tr>\
                     <tr><th>{}</th><td><details><summary>{}</summary><code>{}</code></details></td></tr>",
                    t("Relay", "Relay"),
                    esc(&settings.relay),
                    t("User (id)", "Usuário (id)"),
                    esc(&settings.id),
                    t("Password", "Senha"),
                    t("show", "mostrar"),
                    esc(&settings.secret),
                    t("Proxy for the operator", "Proxy para o operador"),
                    t("show", "mostrar"),
                    esc(&proxy_url(settings, port, true)),
                ));
                if let Some(status) = status {
                    body.push_str(&format!(
                        "<tr><th>{}</th><td>{} / {}</td></tr>\
                         <tr><th>{}</th><td>{} {}</td></tr>",
                        t("Received / sent", "Recebido / enviado"),
                        bytes_text(status.bytes_received),
                        bytes_text(status.bytes_sent),
                        t("Counting since", "Contando desde"),
                        esc(&status.counting_since),
                        t("(UTC)", "(UTC)"),
                    ));
                }
                if let Some(seen) = status.and_then(|s| s.network.as_ref()) {
                    body.push_str(&format!(
                        "<tr><th>{}</th><td>{} ({})</td></tr>",
                        t("Network", "Rede"),
                        esc(&seen.text()),
                        if settings.mobile_data {
                            t("mobile data allowed", "dados móveis permitidos")
                        } else {
                            t("only Wi-Fi", "só Wi-Fi")
                        }
                    ));
                }
                if let Some(code) = status.and_then(|s| s.battery_unread.as_deref()) {
                    body.push_str(&format!(
                        "<tr><th>{}</th><td>{}</td></tr>",
                        t("Battery", "Bateria"),
                        if code == crate::android::TERMUX_API_MISSING {
                            t(
                                "not read: Termux:API is not installed, so a low battery does not stop new connections",
                                "não lida: falta o Termux:API, então a bateria fraca não segura novas conexões",
                            )
                        } else {
                            t(
                                "not read: Termux:API did not answer, so a low battery does not stop new connections",
                                "não lida: o Termux:API não respondeu, então a bateria fraca não segura novas conexões",
                            )
                        }
                    ));
                }
                if let Some(battery) = status.and_then(|s| s.battery) {
                    body.push_str(&format!(
                        "<tr><th>{}</th><td>{}% ({})</td></tr>",
                        t("Battery", "Bateria"),
                        battery.percent,
                        if battery.plugged {
                            t("on a charger", "no carregador")
                        } else {
                            t(
                                "on its battery; below 60% new streams wait",
                                "na bateria; abaixo de 60% as novas conexões esperam",
                            )
                        }
                    ));
                }
                if let Some(hours) = &settings.lend_hours {
                    body.push_str(&format!(
                        "<tr><th>{}</th><td><code>{}</code></td></tr>",
                        t("Hours", "Horário"),
                        esc(hours)
                    ));
                }
                body.push_str("</table>");
            }
            if settings.enabled {
                let paused = settings.paused_until.is_some_and(|until| until > now);
                let (action, label) = if paused {
                    ("/resume", t("Resume now", "Retomar agora"))
                } else {
                    ("/pause", t("Pause 1 hour", "Pausar 1 hora"))
                };
                body.push_str(&format!(
                    "<div><form method=\"post\" action=\"{action}\"><button>{label}</button></form> \
                     <form method=\"post\" action=\"/off\"><button>{}</button></form></div>\
                     <p class=\"hint\">{}</p>",
                    t("Stop sharing", "Parar de compartilhar"),
                    t(
                        "A connection already open finishes; new ones wait. The same at a terminal: <code>shutup-and-run internet pause --for 1h</code>, <code>internet resume</code>, <code>internet off</code>.",
                        "Uma conexão já aberta termina; as novas esperam. O mesmo num terminal: <code>shutup-and-run internet pause --for 1h</code>, <code>internet resume</code>, <code>internet off</code>."
                    )
                ));
            }
        }
    }
    format!(
        "<!doctype html><html lang=\"{}\"><head><meta charset=\"utf-8\">\
         <meta name=\"viewport\" content=\"width=device-width, initial-scale=1\">\
         <meta http-equiv=\"refresh\" content=\"10\">\
         <title>shutup-and-run: {}</title>\
         <style>body{{font:15px system-ui,sans-serif;max-width:46em;margin:2em auto;padding:0 1em}}\
         .bad b{{color:#b00}}.ok b{{color:#070}}.hint{{color:#555}}th{{text-align:left;padding-right:1em}}\
         code{{word-break:break-all}}form{{display:inline}}button{{font:inherit;padding:.3em .8em}}</style></head><body><h1>{}</h1>{body}</body></html>",
        if pt { "pt-BR" } else { "en" },
        t("internet sharing", "compartilhar internet"),
        t("Internet sharing", "Compartilhar internet"),
    )
}

#[cfg(test)]
mod tests {
    use super::*;

    fn settings(relay: &str) -> Settings {
        Settings {
            enabled: true,
            relay: relay.to_string(),
            id: "pc-test".to_string(),
            secret: "0123456789abcdef0123456789abcdef".to_string(),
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

    #[test]
    fn only_an_address_on_the_internet_is_lent() {
        for private in [
            "127.0.0.1",
            "10.1.2.3",
            "172.16.0.1",
            "192.168.1.1",
            "169.254.1.1",
            "100.64.0.1",
            "0.0.0.0",
            "224.0.0.1",
            "255.255.255.255",
            "::1",
            "fe80::1",
            "fd00::1",
            "::ffff:192.168.0.1",
            "198.18.0.1",
        ] {
            assert!(!is_public(private.parse().unwrap()), "{private}");
        }
        for public in [
            "8.8.8.8",
            "200.160.2.3",
            "2001:4860:4860::8888",
            "100.128.0.1",
        ] {
            assert!(is_public(public.parse().unwrap()), "{public}");
        }
    }

    #[test]
    fn a_target_is_host_and_port_with_nothing_that_ends_a_line() {
        assert!(valid_target("example.com:443"));
        assert!(valid_target("[2001:db8::1]:443"));
        assert!(!valid_target("example.com"));
        assert!(!valid_target("example.com:0"));
        assert!(!valid_target("example.com:443\nC x:1"));
        assert!(!valid_target("exa mple.com:443"));
        assert!(valid_word("pc-natal-01", 1..=64));
        assert!(!valid_word("pc natal", 1..=64));
    }

    #[test]
    fn the_status_says_what_the_process_wrote_and_when_it_stopped() {
        let s = settings("relay.example.com:7000");
        let now = 1_800_000_000;
        let mut status = Status {
            state: "connected".to_string(),
            id: s.id.clone(),
            relay: s.relay.clone(),
            idle: 4,
            bytes_received: 2048,
            updated_at: crate::status::unix_to_iso(now - 10),
            ..Status::default()
        };
        let lines = checks(&s, Some(&status), now);
        assert!(lines[0].ok, "{:?}", lines[0].detail);
        assert!(lines[0].detail.contains("4 idle"));

        status.updated_at = crate::status::unix_to_iso(now - 600);
        assert_eq!(checks(&s, Some(&status), now)[0].code(), NOT_RUNNING);
        assert_eq!(checks(&s, None, now)[0].code(), NOT_RUNNING);

        status.updated_at = crate::status::unix_to_iso(now);
        status.state = "connecting".to_string();
        status.last_error = Some("the relay relay.example.com:7000: refused".to_string());
        let line = &checks(&s, Some(&status), now)[0];
        assert_eq!(line.code(), RELAY_UNREACHABLE);
        assert!(
            line.hint().contains("relay.example.com:7000"),
            "{}",
            line.hint()
        );

        status.state = "waiting".to_string();
        status.hold = Some(Hold {
            code: "METERED_NETWORK".to_string(),
            detail: "metered".to_string(),
            resumes_at: None,
        });
        let line = &checks(&s, Some(&status), now)[0];
        assert_eq!(line.code(), WAITING);
        assert!(line.soft);

        let off = Settings {
            enabled: false,
            ..s.clone()
        };
        assert!(checks(&off, None, now)[0].ok);

        let (value, text, code) = status_out(Some(&s), Some(&status), now);
        assert_eq!(code, 0, "a wait is not a failure");
        assert!(!text.contains(&s.secret) && !value.to_string().contains(&s.secret));
        assert!(text.contains("http://pc-test:***@relay.example.com:"));
        let (_, _, code) = status_out(None, None, now);
        assert_eq!(code, 0);
    }

    #[test]
    fn the_proxy_address_is_the_relays_host_and_the_port_it_gave() {
        let s = settings("relay.example.com:7000");
        assert_eq!(
            proxy_url(&s, Some(8080), true),
            "http://pc-test:0123456789abcdef0123456789abcdef@relay.example.com:8080"
        );
        assert_eq!(
            proxy_url(&s, None, false),
            "http://pc-test:***@relay.example.com:PROXY_PORT"
        );
    }

    #[test]
    fn the_file_round_trips_and_an_unknown_field_is_refused() {
        let dir = std::env::temp_dir().join(format!("sar-internet-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let s = settings("relay.example.com:7000");
        write_settings(&dir, &s).unwrap();
        assert_eq!(read_settings(&dir), Some(s));
        std::fs::write(dir.join(FILE), r#"{"enabled":true,"extra":1}"#).unwrap();
        assert_eq!(read_settings(&dir), None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn on_without_a_relay_needs_one_already_set() {
        let dir = std::env::temp_dir().join(format!("sar-internet-n-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        // Nothing set yet: the usage, and nothing written.
        let args = ["--lend-on-presenting"].map(String::from);
        assert_eq!(on_cli(&dir, &args).await.unwrap(), ExitCode::from(2));
        assert!(!dir.join(FILE).exists());
        // Set, but --tls without a relay names no relay to check.
        std::fs::create_dir_all(&dir).unwrap();
        write_settings(&dir, &settings("relay.example.com:7000")).unwrap();
        let args = ["--tls"].map(String::from);
        assert_eq!(on_cli(&dir, &args).await.unwrap(), ExitCode::from(2));
        // The field is left out of a file that does not need it, and read.
        let mut s = settings("relay.example.com:7000");
        assert!(!serde_json::to_string(&s).unwrap().contains("presenting"));
        s.lend_on_presenting = true;
        write_settings(&dir, &s).unwrap();
        assert_eq!(load_settings(&dir), Ok(Some(s)));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[tokio::test]
    async fn an_unreadable_file_is_said_and_never_made_again_over() {
        let dir = std::env::temp_dir().join(format!("sar-internet-u-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        let s = settings("relay.example.com:7000");
        write_settings(&dir, &s).unwrap();
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(
                mode & 0o777,
                0o600,
                "the password's file is the user's only"
            );
        }
        assert_eq!(load_settings(&dir), Ok(Some(s.clone())));
        // A value in the wrong place: serde would quote it; the error never does.
        let broken = format!(r#"{{"enabled":"{}"}}"#, s.secret);
        std::fs::write(dir.join(FILE), &broken).unwrap();
        let error = load_settings(&dir).unwrap_err();
        assert!(
            error.contains("internet.json") && !error.contains(&s.secret),
            "{error}"
        );
        let args = ["--relay", "relay.example.com:7000"].map(String::from);
        let refused = on_cli(&dir, &args).await.unwrap_err();
        assert!(refused.starts_with(SETTINGS_UNREADABLE), "{refused}");
        assert!(!refused.contains(&s.secret));
        assert_eq!(std::fs::read_to_string(dir.join(FILE)).unwrap(), broken);
        assert!(set_pause(&dir, None)
            .unwrap_err()
            .starts_with(SETTINGS_UNREADABLE));
        assert_eq!(status_cli(&dir, &[]).unwrap(), ExitCode::from(1));
        assert_eq!(unreadable_check(&error).code(), SETTINGS_UNREADABLE);
        // Cut short, as a write a power cut stopped.
        std::fs::write(dir.join(FILE), r#"{"enabled":tr"#).unwrap();
        assert!(load_settings(&dir).unwrap_err().contains("cut short"));
        std::fs::remove_file(dir.join(FILE)).unwrap();
        assert_eq!(load_settings(&dir), Ok(None));
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_paused_worker_holds_new_streams() {
        let dir = std::env::temp_dir().join(format!("sar-internet-p-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        let path = dir.join("status.json");
        let now = 1_800_000_000;
        let doc = json!({"state": "draining", "updated_at": crate::status::unix_to_iso(now)});
        std::fs::write(&path, doc.to_string()).unwrap();
        let s = settings("relay.example.com:7000");
        assert_eq!(
            hold_now(&s, Some(&path), None, None, now, 0).unwrap().code,
            "WORKER_PAUSED"
        );
        let doc = json!({"state": "idle", "updated_at": crate::status::unix_to_iso(now)});
        std::fs::write(&path, doc.to_string()).unwrap();
        if !cfg!(windows) {
            assert_eq!(hold_now(&s, Some(&path), None, None, now, 0), None);
        }
        // A server drained by its operator still lends its connection.
        let doc = json!({"state": "draining", "limits": {"profile": "server"},
            "updated_at": crate::status::unix_to_iso(now)});
        std::fs::write(&path, doc.to_string()).unwrap();
        if !cfg!(windows) {
            assert_eq!(hold_now(&s, Some(&path), None, None, now, 0), None);
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn an_invitation_is_the_relay_the_login_and_the_token_in_one_line() {
        let found = parse_join(
            "sar://vm-1:abcdefghijklmnop0123@relay.example.com:7000?token=relay-token-0123",
        )
        .unwrap();
        assert_eq!(found.relay, "relay.example.com:7000");
        assert_eq!(found.token.as_deref(), Some("relay-token-0123"));
        assert_eq!(
            found.login,
            Some(("vm-1".to_string(), "abcdefghijklmnop0123".to_string()))
        );
        let open = parse_join(" sar://vm-1:abcdefghijklmnop0123@203.0.113.7:7000/ ").unwrap();
        assert_eq!(
            (open.relay.as_str(), open.token),
            ("203.0.113.7:7000", None)
        );
        // A public invitation: the relay alone; the PC makes its login.
        let public = parse_join("sar://relay.example.com:7000").unwrap();
        assert_eq!(
            (public.relay.as_str(), public.token, public.login),
            ("relay.example.com:7000", None, None)
        );
        for bad in [
            "sar://relay.example.com",
            "sar://:7000",
            "vm-1:abcdefghijklmnop0123@relay.example.com:7000",
            "sar://vm-1:short-pass@relay.example.com:7000",
            "sar://vm-1:abcdefghijklmnop0123@relay.example.com",
            "sar://vm-1:abcdefghijklmnop0123@relay.example.com:7000?tok=relay-token-0123",
            "sar://vm-1:abcdefghijklmnop0123@relay.example.com:7000?token=x y",
            "sar://vm1+vm2:abcdefghijklmnop0123@relay.example.com:7000",
            // A pin is for TLS, and is 64 hex digits.
            "sar://vm-1:abcdefghijklmnop0123@relay.example.com:7000?pin=AB",
            "sars://vm-1:abcdefghijklmnop0123@relay.example.com:7000?pin=AB",
            "https://vm-1:abcdefghijklmnop0123@relay.example.com:7000",
        ] {
            let e = parse_join(bad).unwrap_err();
            assert!(
                !e.contains("abcdefghijklmnop") && !e.contains("relay-token"),
                "{e}"
            );
        }
    }

    #[test]
    fn sars_is_tls_and_carries_a_pin_only_with_it() {
        let found = parse_join(
            "sars://vm-1:abcdefghijklmnop0123@relay.example.com:7000?token=relay-token-0123",
        )
        .unwrap();
        assert!(found.tls);
        assert_eq!(found.pin, None);
        assert_eq!(found.token.as_deref(), Some("relay-token-0123"));
        let pin = "ab".repeat(32);
        let pinned = parse_join(&format!(
            "sars://relay.example.com:7000?pin={pin}&token=relay-token-0123"
        ))
        .unwrap();
        assert_eq!(
            pinned.pin.as_deref(),
            Some(format!("{}AB", "AB:".repeat(31)).as_str())
        );
        assert_eq!(pinned.token.as_deref(), Some("relay-token-0123"));
        assert!(!parse_join("sar://relay.example.com:7000").unwrap().tls);
        // The discovery answer says the same with two fields.
        let found = parse_discovery(
            format!(r#"{{"relay":"relay.example.com:7000","tls":true,"pin":"{pin}"}}"#).as_bytes(),
        )
        .unwrap();
        assert!(found.tls && found.pin.is_some());
        let e = parse_discovery(
            format!(r#"{{"relay":"r.example.com:7000","pin":"{pin}"}}"#).as_bytes(),
        )
        .unwrap_err();
        assert!(e.contains("TLS"), "{e}");
        // The proxy a TLS relay gives is https.
        let mut s = settings("relay.example.com:7000");
        s.relay_tls = true;
        assert!(proxy_url(&s, Some(8080), false).starts_with("https://pc-test:"));
    }

    #[test]
    fn a_login_from_the_operator_is_checked_and_never_repeated() {
        let (id, secret) = parse_login("pc-ana-01:abcdefghijklmnop0123").unwrap();
        assert_eq!(
            (id.as_str(), secret.as_str()),
            ("pc-ana-01", "abcdefghijklmnop0123")
        );
        for bad in [
            "pc-ana-01",
            "pc-ana-01:short-pass",
            ":abcdefghijklmnop0123",
            "pc ana:abcdefghijklmnop0123",
        ] {
            let e = parse_login(bad).unwrap_err();
            assert!(
                !e.contains("short-pass") && !e.contains("abcdefghijklmnop"),
                "{e}"
            );
        }
    }

    #[test]
    fn wait_takes_only_an_answer_written_after_it_began() {
        let s = settings("relay.example.com:7000");
        let since = 1_800_000_000;
        let status = |state: &str, at: i64, connected: Option<i64>| Status {
            state: state.to_string(),
            relay: s.relay.clone(),
            id: s.id.clone(),
            connected_since: connected.map(crate::status::unix_to_iso),
            updated_at: crate::status::unix_to_iso(at),
            ..Status::default()
        };
        // Before `on`: what the last run said is not the answer.
        assert!(!settled(
            &status("refused", since - 1, None),
            &s,
            since,
            false
        ));
        assert!(!settled(
            &status("connecting", since + 5, None),
            &s,
            since,
            false
        ));
        assert!(settled(
            &status("refused", since + 5, None),
            &s,
            since,
            false
        ));
        assert!(settled(
            &status("waiting", since + 5, None),
            &s,
            since,
            false
        ));
        // A new login needs a connection made after it; the same one does not.
        let old_link = status("connected", since + 5, Some(since - 600));
        assert!(!settled(&old_link, &s, since, false));
        assert!(settled(&old_link, &s, since, true));
        assert!(settled(
            &status("connected", since + 5, Some(since + 2)),
            &s,
            since,
            false
        ));
    }

    #[test]
    fn a_pause_holds_new_streams_until_it_ends() {
        let now = 1_800_000_000;
        let s = Settings {
            paused_until: Some(now + 3600),
            ..settings("relay.example.com:7000")
        };
        let hold = hold_now(&s, None, None, None, now, 0).unwrap();
        assert_eq!(hold.code, PAUSED);
        assert_eq!(hold.resumes_at, Some(now + 3600));
        if !cfg!(windows) {
            assert_eq!(hold_now(&s, None, None, None, now + 3600, 0), None);
        }
        // An older file, without the field, still reads.
        let mut doc = serde_json::to_value(settings("relay.example.com:7000")).unwrap();
        doc.as_object_mut().unwrap().remove("paused_until");
        assert!(serde_json::from_value::<Settings>(doc).is_ok());
    }

    #[tokio::test]
    async fn the_page_pauses_and_resumes_only_from_itself() {
        use tower::ServiceExt;
        let dir = std::env::temp_dir().join(format!("sar-internet-b-{}", std::process::id()));
        let _ = std::fs::create_dir_all(&dir);
        write_settings(&dir, &settings("relay.example.com:7000")).unwrap();
        let post = |path: &str, origin: &str| {
            let mut request = axum::http::Request::post(path)
                .header("host", "127.0.0.1:8788")
                .header("origin", origin)
                .body(axum::body::Body::empty())
                .unwrap();
            request
                .extensions_mut()
                .insert(axum::extract::ConnectInfo(SocketAddr::from((
                    [127, 0, 0, 1],
                    9,
                ))));
            request
        };
        let app = Page { dir: dir.clone() }.router();
        let other = app
            .clone()
            .oneshot(post("/pause", "http://evil.example"))
            .await
            .unwrap();
        assert_eq!(other.status(), 403);
        assert_eq!(read_settings(&dir).unwrap().paused_until, None);
        let ok = app
            .clone()
            .oneshot(post("/pause", "http://127.0.0.1:8788"))
            .await
            .unwrap();
        assert!(ok.status().is_redirection());
        let until = read_settings(&dir).unwrap().paused_until.unwrap();
        assert!(until > crate::status::now_unix() + 3500);
        let html = render(
            read_settings(&dir).as_ref(),
            None,
            crate::status::now_unix(),
            false,
        );
        assert!(html.contains("action=\"/resume\"") && html.contains("action=\"/off\""));
        app.oneshot(post("/resume", "http://127.0.0.1:8788"))
            .await
            .unwrap();
        assert_eq!(read_settings(&dir).unwrap().paused_until, None);
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn the_page_names_the_state_and_hides_the_password_until_asked() {
        let s = settings("relay.example.com:7000");
        let html = render(Some(&s), None, 1_800_000_000, true);
        assert!(html.contains("Compartilhar internet"));
        assert!(html.contains("<details><summary>mostrar</summary>"));
        assert!(html.contains("Pausar 1 hora") && html.contains("Parar de compartilhar"));
        let off = render(None, None, 1_800_000_000, false);
        assert!(off.contains("internet on --relay"));
    }

    #[test]
    fn the_days_bytes_past_the_limit_hold_new_streams_until_midnight() {
        let s = Settings {
            max_day_bytes: Some(1000),
            ..settings("relay.example.com:7000")
        };
        let now = 1_800_000_000;
        assert_eq!(hold_now(&s, None, None, None, now, 999), None);
        let hold = hold_now(&s, None, None, None, now, 1000).unwrap();
        assert_eq!(hold.code, DAILY_LIMIT);
        let midnight = hold.resumes_at.unwrap();
        assert!(midnight > now && midnight - now <= 86_400);
    }

    /// After a sleep, a stream whose other end is gone carries nothing
    /// and is closed, so it does not hold a place for good.
    #[tokio::test]
    async fn a_stream_with_nothing_crossing_is_closed() {
        let (mut a, _a_far) = tokio::io::duplex(64);
        let (mut b, _b_far) = tokio::io::duplex(64);
        let began = std::time::Instant::now();
        let moved = splice(&mut a, &mut b, Duration::from_millis(100)).await;
        assert_eq!(moved, (0, 0));
        assert!(began.elapsed() < Duration::from_secs(2));
    }

    /// A phone that moves from Wi-Fi to mobile data, or gets a new address,
    /// dials the relay again at once: its old connections are dead, and
    /// waiting for 30 s of silence would leave the operator with none.
    #[tokio::test]
    async fn a_new_network_dials_the_relay_again_at_once() {
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let relay = listener.local_addr().unwrap().to_string();
        let dialed = Arc::new(AtomicUsize::new(0));
        let count = dialed.clone();
        tokio::spawn(async move {
            loop {
                let (s, _) = listener.accept().await.unwrap();
                count.fetch_add(1, Ordering::Relaxed);
                tokio::spawn(async move {
                    let mut s = tokio::io::BufReader::new(s);
                    let mut line = String::new();
                    while s.read_line(&mut line).await.is_ok_and(|n| n > 0) {
                        let answer = if line.starts_with(HELLO) {
                            "OK 8080\n"
                        } else {
                            "P\n"
                        };
                        if s.get_mut().write_all(answer.as_bytes()).await.is_err() {
                            return;
                        }
                        line.clear();
                    }
                });
            }
        });
        let (_s_tx, s_rx) = watch::channel(settings(&relay));
        let (_h_tx, h_rx) = watch::channel(None);
        let shared = Arc::new(Shared::default());
        // Pings far apart: only the change can make it dial again this soon.
        let opts = Opts {
            ping: Duration::from_secs(20),
            silent: Duration::from_secs(60),
            ..Opts::default()
        };
        spawn_links(s_rx, h_rx, shared.clone(), opts);
        let reached = |n: usize| {
            let dialed = dialed.clone();
            async move {
                for _ in 0..100 {
                    if dialed.load(Ordering::Relaxed) >= n {
                        return true;
                    }
                    tokio::time::sleep(Duration::from_millis(50)).await;
                }
                false
            }
        };
        assert!(reached(IDLE_CONNECTIONS).await, "the links never connected");
        tokio::time::sleep(Duration::from_millis(300)).await;
        assert_eq!(dialed.load(Ordering::Relaxed), IDLE_CONNECTIONS);
        shared.network_changed();
        assert!(
            reached(2 * IDLE_CONNECTIONS).await,
            "dialed {} times after the change",
            dialed.load(Ordering::Relaxed)
        );
    }

    #[test]
    fn a_phone_on_its_battery_below_sixty_percent_holds_new_streams() {
        use crate::android::Battery;
        let now = 1_800_000_000;
        let s = settings("relay.example.com:7000");
        let low = Battery {
            percent: 45,
            plugged: false,
        };
        let hold = hold_now(&s, None, Some(low.feed()), None, now, 0).unwrap();
        assert_eq!(hold.code, crate::lending::BATTERY_LOW);
        assert!(hold.detail.contains("45%"), "{}", hold.detail);
        let charging = Battery {
            plugged: true,
            ..low
        };
        assert_eq!(
            hold_now(&s, None, Some(charging.feed()), None, now, 0),
            None
        );
        let full = Battery { percent: 90, ..low };
        assert_eq!(hold_now(&s, None, Some(full.feed()), None, now, 0), None);
        let status = Status {
            state: "waiting".to_string(),
            hold: Some(hold),
            battery: Some(low),
            updated_at: crate::status::unix_to_iso(now),
            ..Status::default()
        };
        let (value, text, _) = status_out(Some(&s), Some(&status), now);
        assert!(
            text.contains(
                "battery: 45%, on its battery; below 60% on its battery, new streams wait"
            ),
            "{text}"
        );
        assert_eq!(value["status"]["battery"]["percent"], 45);
        assert!(render(Some(&s), Some(&status), now, true).contains("45% (na bateria"));
        let pc = serde_json::to_value(Status::default()).unwrap();
        assert!(pc.get("battery").is_none(), "{pc}");
    }

    #[test]
    fn a_phone_without_termux_api_says_its_battery_is_not_read() {
        let now = 1_800_000_000;
        let s = settings("relay.example.com:7000");
        let status = Status {
            state: "connected".to_string(),
            id: s.id.clone(),
            relay: s.relay.clone(),
            battery_unread: Some(crate::android::TERMUX_API_MISSING.to_string()),
            updated_at: crate::status::unix_to_iso(now),
            ..Status::default()
        };
        let (value, text, code) = status_out(Some(&s), Some(&status), now);
        // Something to know, not a failure: it still shares.
        assert_eq!(code, 0, "{text}");
        assert!(
            text.contains("not read (Termux:API is not installed)"),
            "{text}"
        );
        assert!(text.contains("pkg install termux-api"), "{text}");
        let checks = value["checks"].as_array().unwrap();
        assert!(
            checks.iter().any(|c| c["code"] == "TERMUX_API_MISSING"),
            "{value}"
        );
        assert_eq!(value["status"]["battery_unread"], "TERMUX_API_MISSING");
        assert!(render(Some(&s), Some(&status), now, true).contains("falta o Termux:API"));
        // A PC never carries it.
        let pc = serde_json::to_value(Status::default()).unwrap();
        assert!(pc.get("battery_unread").is_none(), "{pc}");
    }

    #[test]
    fn a_phone_off_wifi_holds_new_streams_unless_mobile_data_was_allowed() {
        use crate::android::{Kind, Network, Seen, NOT_ON_WIFI};
        let now = 1_800_000_000;
        let on = |kind, name: &str| Network {
            seen: Seen {
                kind,
                interface: Some(name.to_string()),
            },
            address: None,
        };
        let s = settings("relay.example.com:7000");
        let mobile = on(Kind::Mobile, "rmnet_data0");
        let hold = hold_now(&s, None, None, Some(&mobile), now, 0).unwrap();
        assert_eq!(hold.code, NOT_ON_WIFI);
        assert!(
            hold.detail.contains("mobile data (rmnet_data0)"),
            "{}",
            hold.detail
        );
        let wifi = on(Kind::Wifi, "wlan0");
        assert_eq!(hold_now(&s, None, None, Some(&wifi), now, 0), None);
        let allowed = Settings {
            mobile_data: true,
            ..s.clone()
        };
        assert_eq!(hold_now(&allowed, None, None, Some(&mobile), now, 0), None);
        // A PC reads no network: nothing changes there.
        assert_eq!(hold_now(&s, None, None, None, now, 0), None);

        // The status line has the phone's own code, and names the network.
        let status = Status {
            state: "waiting".to_string(),
            id: s.id.clone(),
            relay: s.relay.clone(),
            hold: Some(hold),
            network: Some(mobile.seen.clone()),
            updated_at: crate::status::unix_to_iso(now),
            ..Status::default()
        };
        let line = &checks(&s, Some(&status), now)[0];
        assert_eq!(line.code(), NOT_ON_WIFI);
        assert!(line.hint().contains("--mobile-data"), "{}", line.hint());
        let (value, text, _) = status_out(Some(&s), Some(&status), now);
        assert!(
            text.contains("network: mobile data (rmnet_data0); shares only on Wi-Fi"),
            "{text}"
        );
        assert_eq!(value["status"]["network"]["kind"], "mobile");
        assert!(render(Some(&s), Some(&status), now, true).contains("só Wi-Fi"));
        // On a PC the file and the status do not change.
        let file = serde_json::to_value(&s).unwrap();
        assert!(file.get("mobile_data").is_none(), "{file}");
        let pc = serde_json::to_value(Status::default()).unwrap();
        assert!(pc.get("network").is_none(), "{pc}");
    }

    #[test]
    fn bytes_read_as_a_person_says_them() {
        assert_eq!(bytes_text(0), "0 B");
        assert_eq!(bytes_text(7040), "6.9 KiB");
        assert_eq!(bytes_text(1_010_749), "987.1 KiB");
        assert_eq!(bytes_text(3 << 30), "3.0 GiB");
    }

    #[test]
    fn the_unit_runs_the_process_again_when_it_fails() {
        let unit = unit_text(Path::new("/usr/local/bin/shutup-and-run"));
        assert!(unit.contains("ExecStart=/usr/local/bin/shutup-and-run internet serve"));
        assert!(unit.contains("Restart=on-failure"));
    }
}
