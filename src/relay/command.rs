//! The command: `relay`, its flags and its variables.

use super::*;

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
pub(super) fn parse_open(text: &str) -> Result<(u16, String, String), String> {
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
pub(super) fn read_token(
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

pub(super) fn yes(env: &str) -> bool {
    std::env::var(env).is_ok_and(|v| matches!(v.trim(), "1" | "true" | "yes"))
}

/// The certificate, or `None` for `--plain`: one of the two, said.
pub(super) fn tls_choice(
    flags: &crate::wsl::Flags,
) -> Result<Option<Arc<crate::tls::Server>>, String> {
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

pub(super) async fn run(args: &[String]) -> Result<(), String> {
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
