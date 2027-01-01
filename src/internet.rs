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

mod command;
mod link;
mod page;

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

pub use command::*;
pub use link::*;
pub(crate) use page::*;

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

#[cfg(test)]
mod tests;
