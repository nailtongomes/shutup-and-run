//! The containers' side: an HTTP proxy, and what the administrator asks.

use super::*;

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

pub(super) struct Request {
    pub(super) connect: bool,
    /// `GET /status`, sent to the relay itself: the PC's state.
    pub(super) status: bool,
    /// `/pcs` and below, sent to the relay itself, for the operator.
    pub(super) admin: Option<Admin>,
    /// `Authorization: Bearer`, read only for `GET /pcs`.
    pub(super) bearer: Option<String>,
    pub(super) target: String,
    /// The head to send on, for a plain `http://` request.
    pub(super) head: Vec<u8>,
    pub(super) login: Option<(String, String)>,
}

/// The request's head: `CONNECT host:port`, or `GET http://host/path` turned
/// into `GET /path` with the proxy's own headers left out.
pub(super) fn parse_head(lines: &[String]) -> Result<Request, &'static str> {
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

pub(super) async fn read_head(client: &mut Link) -> Result<Vec<String>, &'static str> {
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

pub(super) async fn answer(client: &mut Link, status: &str, extra: &str, text: &str) {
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

pub(super) async fn answer_json(client: &mut Link, value: &serde_json::Value) {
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
pub(super) enum Admin {
    List,
    Secret(String),
    Suspend(String),
    Resume(String),
}

impl Admin {
    pub(super) fn parse(method: &str, uri: &str) -> Option<Admin> {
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

pub(super) async fn answer_admin(
    relay: &Relay,
    client: &mut Link,
    bearer: Option<String>,
    admin: Admin,
) {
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
pub(super) enum Refused {
    Login,
    Status(&'static str, String),
}

/// A stream open on a PC, its place among the PC's streams, and its stats.
pub(super) type Opened = (String, OwnedSemaphorePermit, Link, Arc<Stats>);

/// Sends `C target` on a claimed connection: `true` when the PC says `A`.
pub(super) async fn ask_pc(link: &mut Link, target: &str) -> bool {
    ask_line(link, &format!("C {target}\n")).await
}

/// Sends one line on a claimed connection: `true` when the other end says
/// `A` at once.
pub(super) async fn ask_line(link: &mut Link, line: &str) -> bool {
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
pub(super) async fn open_on_pc(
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
pub(super) async fn open_in_group(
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

pub(super) async fn proxy(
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
