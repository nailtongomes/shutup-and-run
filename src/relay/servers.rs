//! Servers reached through the relay (0.2.50).

use super::*;

/// The methods of the API a server is asked with through `/s/ID/`, and of
/// the operator's routes.
pub(super) fn is_http(line: &str) -> bool {
    [
        "GET ", "POST ", "DELETE ", "PUT ", "PATCH ", "HEAD ", "OPTIONS ",
    ]
    .iter()
    .any(|method| line.starts_with(method))
}

/// `METHOD /s/ID/rest VERSION`: the server's id and the path it is asked
/// for (`/` when there is none), or `None` for another route.
pub(super) fn server_path(first: &str) -> Option<(&str, String)> {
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
pub(super) fn server_head(
    lines: &[String],
    from: IpAddr,
) -> Result<(String, Vec<u8>), &'static str> {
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
pub(super) async fn open_on_server(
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
pub(super) async fn to_server(relay: &Relay, mut client: Link, lines: &[String], from: IpAddr) {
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
pub(super) async fn next_line(link: &mut Link) -> Result<String, String> {
    loop {
        let line = read_line(link).await?;
        if line != "P" {
            return Ok(line);
        }
    }
}

// ---------------------------------------------------------------------------
// CLI
