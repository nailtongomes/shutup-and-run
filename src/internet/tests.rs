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
    let found =
        parse_join("sar://vm-1:abcdefghijklmnop0123@relay.example.com:7000?token=relay-token-0123")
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
    let e =
        parse_discovery(format!(r#"{{"relay":"r.example.com:7000","pin":"{pin}"}}"#).as_bytes())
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
        text.contains("battery: 45%, on its battery; below 60% on its battery, new streams wait"),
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
