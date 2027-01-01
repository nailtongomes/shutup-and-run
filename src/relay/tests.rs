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
                    .write_all(
                        b"HTTP/1.1 200 OK\r\nContent-Length: 5\r\nConnection: close\r\n\r\nhello",
                    )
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
    s.write_all(
        format!(
            "CONNECT {site} HTTP/1.1\r\nHost: {site}\r\nProxy-Authorization: Basic {auth}\r\n\r\n"
        )
        .as_bytes(),
    )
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
    let connect = format!("CONNECT {site} HTTP/1.1\r\nProxy-Authorization: Basic {auth}\r\n\r\n");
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
    let (id, _, got) = greeting(&format!("{hello} tok-12345678 {}", about.word()), token).unwrap();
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
    let connect = format!("CONNECT {site} HTTP/1.1\r\nProxy-Authorization: Basic {auth}\r\n\r\n");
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
    while let Ok(Ok(n)) = tokio::time::timeout(Duration::from_secs(10), s.read(&mut buf)).await {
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
    let Some((cert, key)) = crate::tls::tests::make_cert(&dir, "relay", "relay.test", 30) else {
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
    let Some((cert, key)) = crate::tls::tests::make_cert(&dir, "relay", "relay.test", 30) else {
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
    let production = include_str!("../../examples/relay/compose.yml");
    let dev = include_str!("../../examples/relay/compose.dev.yml");
    for (name, compose) in [("compose.yml", production), ("compose.dev.yml", dev)] {
        assert!(compose.contains(&image), "examples/relay/{name}: {image}");
    }
    assert!(production.contains(TLS_CERT_ENV) && production.contains(ADMIN_TOKEN_ENV));
    assert!(!production.contains(PLAIN_ENV));
    assert!(dev.contains(&format!("{PLAIN_ENV}: \"1\"")));
    // Generic: nothing of anyone's own deployment.
    let example = include_str!("../../examples/relay/.env.example");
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
        head.contains("Upgrade: websocket\r\n") && head.ends_with("Connection: Upgrade\r\n\r\n")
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
        format!("CONNECT example.com:443 HTTP/1.1\r\nProxy-Authorization: Basic {auth}\r\n\r\n"),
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
