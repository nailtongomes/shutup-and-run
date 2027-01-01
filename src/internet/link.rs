//! The PC's side: its links to the relay, and what each one carries.

use super::*;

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
pub(super) async fn tell_waits(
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
pub(super) async fn tell_wait(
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

pub(super) enum Ended {
    /// It carries a stream now; a new idle connection takes its place.
    Claimed,
    /// It was closed on purpose: a wait began or the file changed.
    Closed,
}

pub(super) async fn slot(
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
pub(super) async fn link(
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
pub(super) async fn carry(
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
pub(super) async fn dial(target: &str, private_ok: bool) -> Result<TcpStream, String> {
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
