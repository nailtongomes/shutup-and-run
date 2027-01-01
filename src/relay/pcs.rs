//! The PCs: a connection each, kept open until someone needs it.

use super::*;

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
pub(super) async fn accepted(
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
pub(super) fn joining(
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
pub(super) fn admitted(
    relay: &Relay,
    hello: &str,
) -> Result<(String, String, Hello, bool), &'static str> {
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

pub(super) fn greeting(
    hello: &str,
    token: Option<&str>,
) -> Result<(String, String, Hello), &'static str> {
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

pub(super) async fn agent(relay: Arc<Relay>, stream: crate::tls::Stream, peer: SocketAddr) {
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

pub(super) enum Event {
    Claimed(Result<oneshot::Sender<Link>, oneshot::error::RecvError>),
    Read(Result<Result<bool, String>, tokio::time::error::Elapsed>),
}

/// Answers the PC's pings until a container claims the connection.
pub(super) async fn hold_idle(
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
