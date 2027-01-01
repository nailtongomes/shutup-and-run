use super::*;
use crate::config::Settings;
use crate::viewonly::tests::{browser, KEY};
use serde_json::Value;
use std::collections::HashMap;
use std::net::SocketAddr;
use tokio::net::TcpListener;

const TOKEN: &str = "desktop-test-token";
pub(crate) const PASSWORD: &str = "sar-Vnc1";

/// What the made-up VNC server says its screen is: 400x300, "made up".
pub(crate) const INIT: &[u8] =
    b"\x01\x90\x01\x2c\x20\x18\0\x01\0\xff\0\xff\0\xff\x10\x08\0\0\0\0\0\0\0\x07made up";

/// A VNC server: `version`, `kinds` of security, `PASSWORD` when it is
/// asked, its screen, then every byte back as it came.
pub(crate) async fn fake_vnc(version: &'static [u8; 12], kinds: &'static [u8]) -> u16 {
    fake_vnc_that(version, kinds, true, Default::default()).await
}

/// `fake_vnc`, with no `screen` as in a session of Remote Desktop, and
/// the wrong passwords it was given, counted.
async fn fake_vnc_that(
    version: &'static [u8; 12],
    kinds: &'static [u8],
    screen: bool,
    wrong: Arc<std::sync::atomic::AtomicU32>,
) -> u16 {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut vnc, _)) = listener.accept().await {
            let wrong = wrong.clone();
            tokio::spawn(async move {
                vnc.write_all(version).await.ok()?;
                let mut answer = [0u8; 12];
                vnc.read_exact(&mut answer).await.ok()?;
                assert_eq!(&answer, version);
                vnc.write_all(&[&[kinds.len() as u8], kinds].concat())
                    .await
                    .ok()?;
                let kind = vnc.read_u8().await.ok()?;
                assert!(kinds.contains(&kind));
                if kind == 2 {
                    let challenge: [u8; 16] = std::array::from_fn(|i| i as u8);
                    vnc.write_all(&challenge).await.ok()?;
                    let mut answer = [0u8; 16];
                    vnc.read_exact(&mut answer).await.ok()?;
                    // From openssl's DES, not from this file's.
                    let right = "ced50b89a00b03bc07ef1cc290645c7f";
                    let hex: String = answer.iter().map(|b| format!("{b:02x}")).collect();
                    if hex != right {
                        wrong.fetch_add(1, std::sync::atomic::Ordering::SeqCst);
                        vnc.write_u32(1).await.ok()?;
                        return None;
                    }
                }
                if kind == 2 || version[10] == b'8' {
                    vnc.write_u32(0).await.ok()?;
                }
                // Shared: nobody who has it open is put out.
                assert_eq!(vnc.read_u8().await.ok()?, 1);
                if screen {
                    vnc.write_all(INIT).await.ok()?;
                }
                let (mut from, mut to) = vnc.split();
                tokio::io::copy(&mut from, &mut to).await.ok()
            });
        }
    });
    port
}

/// A Windows server's API, its VNC server at `port`: its URL.
pub(crate) async fn windows_server(extra: &str, port: u16) -> String {
    serve(windows_launcher(extra, port)).await
}

fn windows_launcher(extra: &str, port: u16) -> Arc<Launcher> {
    static N: std::sync::atomic::AtomicU32 = std::sync::atomic::AtomicU32::new(0);
    let n = N.fetch_add(1, std::sync::atomic::Ordering::Relaxed);
    let dir =
        std::env::temp_dir().join(format!("shutup-and-run-desktop-{}-{n}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let mut settings = Settings::from_toml_and_env(
            &format!(
                "token = \"{TOKEN}\"\nmax_slots = 1\nworker_os = \"windows\"\nresource_profile = \"server\"\n\
                 allowlist = [\"https://scripts.example.com/rpa/\"]\nhistory_path = '{}'\n{extra}",
                dir.join("jobs.sqlite").display()
            ),
            &HashMap::from([(crate::config::TEST_WINDOWS_EXE.to_string(), String::new())]),
        )
        .unwrap();
    settings.desktop_port = port;
    Launcher::new(settings, Arc::new(crate::mock::MockRuntime::new())).unwrap()
}

async fn serve(launcher: Arc<Launcher>) -> String {
    let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
    let url = format!("http://{}", listener.local_addr().unwrap());
    let app = crate::api::router(launcher);
    tokio::spawn(async move {
        axum::serve(
            listener,
            app.into_make_service_with_connect_info::<SocketAddr>(),
        )
        .await
    });
    url
}

pub(crate) fn token() -> &'static str {
    TOKEN
}

async fn asked(url: &str) -> (u16, Value) {
    let answer = reqwest::Client::builder()
        .no_proxy()
        .build()
        .unwrap()
        .get(format!("{url}/v1/desktop"))
        .bearer_auth(TOKEN)
        .send()
        .await
        .unwrap();
    (answer.status().as_u16(), answer.json().await.unwrap())
}

const ON: &str = "desktop_view = true\n";
const WITH_PASSWORD: &str = "desktop_view = true\ndesktop_password = \"sar-Vnc1\"";

#[test]
fn a_short_password_is_padded_as_vnc_does() {
    let hex = |b: [u8; 16]| b.iter().map(|b| format!("{b:02x}")).collect::<String>();
    let challenge = std::array::from_fn(|i| i as u8);
    assert_eq!(
        hex(answer_to(challenge, "abc")),
        "9c22b4f2088c3465a1562c4b9d6edb04"
    );
}

#[tokio::test]
async fn it_says_why_the_desktop_does_not_open() {
    let vnc = fake_vnc(b"RFB 003.008\n", &[2, 16]).await;
    let (status, answer) = asked(&windows_server(WITH_PASSWORD, vnc).await).await;
    assert_eq!((status, &answer["desktop"]), (200, &json!("ready")));
    // 3.7 has no result after "none".
    let open = fake_vnc(b"RFB 003.007\n", &[1]).await;
    assert_eq!(asked(&windows_server(ON, open).await).await.0, 200);

    let closed = {
        let listener = TcpListener::bind("127.0.0.1:0").await.unwrap();
        listener.local_addr().unwrap().port()
    };
    let old = fake_vnc(b"RFB 003.003\n", &[2]).await;
    let full = fake_vnc(b"RFB 003.008\n", &[]).await;
    let tls = fake_vnc(b"RFB 003.008\n", &[18]).await;
    for (extra, port, code) in [
        ("", vnc, VIEW_OFF),
        (ON, vnc, PASSWORD_REFUSED),
        (
            "desktop_view = true\ndesktop_password = \"wrong\"",
            vnc,
            PASSWORD_REFUSED,
        ),
        (ON, closed, NOT_AVAILABLE),
        (ON, old, NOT_AVAILABLE),
        (ON, full, NOT_AVAILABLE),
        (WITH_PASSWORD, tls, NOT_AVAILABLE),
    ] {
        let (status, answer) = asked(&windows_server(extra, port).await).await;
        assert_eq!((status, &answer["code"]), (404, &json!(code)), "{extra}");
        let text = answer.to_string();
        assert!(
            !text.contains(PASSWORD) && !text.contains("wrong"),
            "{text}"
        );
    }
}

#[test]
fn only_a_windows_server_takes_the_keys_and_a_password_vnc_can_hold() {
    let load = |extra: &str, windows: bool| {
        let mut env = HashMap::new();
        let mut text = "token = \"desktop-test-token\"\nmax_slots = 1\nhistory_path = '/tmp/x.sqlite'\nresource_profile = \"server\"\n".to_string();
        if windows {
            env.insert(crate::config::TEST_WINDOWS_EXE.to_string(), String::new());
            text += "worker_os = \"windows\"\nallowlist = [\"https://scripts.example.com/rpa/\"]\n";
        } else {
            text += "allowlist = [\"alpine\"]\n";
        }
        Settings::from_toml_and_env(&(text + extra), &env)
    };
    let off = load("", true).unwrap();
    assert!(!off.desktop_view && off.desktop_port == PORT);
    assert!(load(ON, true).unwrap().desktop_view);
    for (extra, windows, why) in [
        (ON, false, "for a Windows server"),
        ("desktop_password = \"x\"", false, "for a Windows server"),
        ("desktop_password = \"nine-long\"", true, "at most 8"),
        ("desktop_password = \"a b\"", true, "at most 8"),
    ] {
        let err = load(extra, windows).unwrap_err();
        assert!(
            err.0.contains(why) && !err.0.contains("nine-long"),
            "{err:?}"
        );
    }
    assert!(crate::config::find_key("desktop_password").unwrap().secret);
}

async fn upgrade(url: &str, auth: &str) -> (String, TcpStream) {
    let host = url.strip_prefix("http://").unwrap();
    let mut socket = TcpStream::connect(host).await.unwrap();
    // The key and its answer are RFC 6455's own.
    let request = format!(
        "GET /v1/desktop/websockify HTTP/1.1\r\nHost: {host}\r\n{auth}Upgrade: websocket\r\n\
             Connection: Upgrade\r\nSec-WebSocket-Key: dGhlIHNhbXBsZSBub25jZQ==\r\n\
             Sec-WebSocket-Version: 13\r\n\r\n"
    );
    socket.write_all(request.as_bytes()).await.unwrap();
    let mut head = Vec::new();
    while !head.ends_with(b"\r\n\r\n") {
        head.push(socket.read_u8().await.unwrap());
    }
    (String::from_utf8(head).unwrap(), socket)
}

async fn frame_of(socket: &mut TcpStream) -> (u8, Vec<u8>) {
    tokio::time::timeout(Duration::from_secs(5), async {
        let opcode = socket.read_u8().await.unwrap();
        let len = match socket.read_u8().await.unwrap() {
            126 => usize::from(socket.read_u16().await.unwrap()),
            127 => socket.read_u64().await.unwrap() as usize,
            n => usize::from(n),
        };
        let mut payload = vec![0; len];
        socket.read_exact(&mut payload).await.unwrap();
        (opcode, payload)
    })
    .await
    .unwrap()
}

#[tokio::test]
async fn the_browser_gets_the_desktop_with_no_password_behind_the_token() {
    let vnc = fake_vnc(b"RFB 003.008\n", &[2]).await;
    let url = windows_server(WITH_PASSWORD, vnc).await;
    let (head, _) = upgrade(&url, "").await;
    assert!(head.starts_with("HTTP/1.1 401"), "{head}");
    let off = windows_server("", vnc).await;
    let auth = format!("Authorization: Bearer {TOKEN}\r\n");
    let (head, _) = upgrade(&off, &auth).await;
    assert!(head.starts_with("HTTP/1.1 404"), "{head}");

    let (head, mut socket) = upgrade(&url, &auth).await;
    assert!(
        head.starts_with("HTTP/1.1 101")
            && head
                .to_lowercase()
                .contains("sec-websocket-accept: s3pplmbitxaq9kygzzhzrbk+xoo="),
        "{head}"
    );
    let hello = b"RFB 003.008\n".to_vec();
    assert_eq!(frame_of(&mut socket).await, (0x82, hello.clone()));
    socket.write_all(&browser(0x2, &hello)).await.unwrap();
    assert_eq!(frame_of(&mut socket).await, (0x82, vec![1, 1]));
    // The choice, `ClientInit` and what follows, in one write and split
    // anywhere; a pong between them is no payload.
    let mut wire = browser(0x2, &[1, 1]);
    wire.extend(browser(0xA, b""));
    wire.extend(browser(0x2, &KEY[..3]));
    wire.extend(browser(0x0, &KEY[3..]));
    for piece in wire.chunks(5) {
        socket.write_all(piece).await.unwrap();
    }
    assert_eq!(frame_of(&mut socket).await, (0x82, vec![0; 4]));
    assert_eq!(frame_of(&mut socket).await, (0x82, INIT.to_vec()));
    let mut echoed = Vec::new();
    while echoed.len() < KEY.len() {
        echoed.extend(frame_of(&mut socket).await.1);
    }
    assert_eq!(echoed, KEY);
    // A picture, larger than any one read.
    let picture: Vec<u8> = (0..200_000u32).map(|n| (n % 251) as u8).collect();
    for chunk in picture.chunks(60_000) {
        socket.write_all(&browser(0x2, chunk)).await.unwrap();
    }
    let mut echoed = Vec::new();
    while echoed.len() < picture.len() {
        echoed.extend(frame_of(&mut socket).await.1);
    }
    assert!(echoed == picture);
    // The browser closes: so does this end.
    socket.write_all(&browser(0x8, b"")).await.unwrap();
    assert_eq!(frame_of(&mut socket).await.0, 0x88);

    // In control too, a frame of more than 1 MiB ends it, at its header.
    let (_, mut socket) = upgrade(&url, &auth).await;
    let greeting = [&hello[..], &[1, 1]].concat();
    socket.write_all(&browser(0x2, &greeting)).await.unwrap();
    for _ in 0..4 {
        assert_eq!(frame_of(&mut socket).await.0, 0x82);
    }
    let mut wire = vec![0x82, 0x80 | 127];
    wire.extend((4u64 << 20).to_be_bytes());
    socket.write_all(&wire).await.unwrap();
    assert_eq!(frame_of(&mut socket).await.0, 0x88);
}

/// `desktop_state` of `/health`, once there is one.
async fn health(url: &str) -> Value {
    let http = reqwest::Client::builder().no_proxy().build().unwrap();
    for _ in 0..200 {
        let answer: Value = http
            .get(format!("{url}/health"))
            .bearer_auth(TOKEN)
            .send()
            .await
            .unwrap()
            .json()
            .await
            .unwrap();
        assert_eq!(answer["desktop"], true);
        if !answer["desktop_state"].is_null() {
            return answer["desktop_state"].clone();
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    panic!("/health never said how the desktop is");
}

/// 0.3.13 (#146): a password taken is not a screen.
#[tokio::test]
async fn a_vnc_server_with_no_screen_is_not_ready() {
    let vnc = fake_vnc_that(b"RFB 003.008\n", &[2], false, Default::default()).await;
    let url = windows_server(WITH_PASSWORD, vnc).await;
    let (status, answer) = asked(&url).await;
    assert_eq!((status, &answer["code"]), (404, &json!(NO_SESSION)));
    assert_eq!(health(&url).await, NO_SESSION);
    let auth = format!("Authorization: Bearer {TOKEN}\r\n");
    let (head, _) = upgrade(&url, &auth).await;
    assert!(head.starts_with("HTTP/1.1 404"), "{head}");
}

/// #151: a session that ended is seen within a minute or so, and not by
/// asking at every reading.
#[tokio::test]
async fn a_screen_that_went_away_is_soon_not_ready() {
    let vnc = fake_vnc_that(b"RFB 003.008\n", &[2], false, Default::default()).await;
    let launcher = windows_launcher(WITH_PASSWORD, vnc);
    let ready = |ago: u64| {
        let at = Instant::now().checked_sub(Duration::from_secs(ago));
        launcher.desktop.0.lock().unwrap().last = Some((Ok(()), at.unwrap()));
    };
    ready(30);
    assert_eq!(Health::state(&launcher), Some("ready"));
    assert!(!launcher.desktop.0.lock().unwrap().asking);
    ready(61);
    assert_eq!(Health::state(&launcher), Some("ready"));
    for _ in 0..100 {
        if Health::state(&launcher) != Some("ready") {
            break;
        }
        tokio::time::sleep(Duration::from_millis(50)).await;
    }
    assert_eq!(Health::state(&launcher), Some(NO_SESSION));
}

/// #151: a message of many frames, more than 1 MiB together, is a stream
/// that goes through; what is held is never more than a frame and a read.
#[tokio::test]
async fn a_message_of_many_frames_is_never_gathered() {
    const FRAME: usize = 700 * 1024;
    let (mut from_browser, from) = tokio::io::duplex(64 * 1024);
    tokio::spawn(async move {
        for opcode in [0x2, 0x0, 0x0, 0x0] {
            // Not the last of its message, and masked with zeros.
            let mut wire = vec![opcode, 0x80 | 127];
            wire.extend((FRAME as u64).to_be_bytes());
            wire.extend([0; 4]);
            wire.extend(vec![7; FRAME]);
            from_browser.write_all(&wire).await.unwrap();
        }
    });
    let mut input = Input {
        from,
        frames: Vec::new(),
        bytes: Vec::new(),
    };
    let mut passed = 0;
    while input.more().await.is_some() {
        let held = input.bytes.len() + input.frames.len();
        assert!(held <= FRAME + 8 * 1024, "{held}");
        passed += std::mem::take(&mut input.bytes).len();
    }
    assert_eq!(passed, 4 * FRAME);
}

/// TightVNC locks 127.0.0.1 out for up to an hour after wrong passwords.
#[tokio::test]
async fn health_never_tries_a_refused_password_again() {
    let wrong = Arc::new(std::sync::atomic::AtomicU32::new(0));
    let vnc = fake_vnc_that(b"RFB 003.008\n", &[2], true, wrong.clone()).await;
    let url = windows_server("desktop_view = true\ndesktop_password = \"wrong\"", vnc).await;
    assert_eq!(health(&url).await, PASSWORD_REFUSED);
    for _ in 0..3 {
        assert_eq!(health(&url).await, PASSWORD_REFUSED);
        assert_eq!(asked(&url).await.1["code"], PASSWORD_REFUSED);
    }
    assert_eq!(wrong.load(std::sync::atomic::Ordering::SeqCst), 1);
    let vnc = fake_vnc(b"RFB 003.008\n", &[2]).await;
    assert_eq!(
        health(&windows_server(WITH_PASSWORD, vnc).await).await,
        "ready"
    );
}

/// Not a test: a panel and a Windows server's API over a real VNC server
/// of this machine, for a hand run in a browser (docs/TESTING.md).
/// `SAR_VNC_PORT=5901 SAR_VNC_PASSWORD=... cargo test -- --ignored a_real_vnc`
#[tokio::test]
#[ignore]
async fn a_real_vnc_server_behind_the_api() {
    let port = std::env::var("SAR_VNC_PORT").unwrap().parse().unwrap();
    let password = std::env::var("SAR_VNC_PASSWORD").unwrap();
    let url = windows_server(
        &format!("desktop_view = true\ndesktop_password = \"{password}\""),
        port,
    )
    .await;
    println!("URL {url} TOKEN {TOKEN}");
    println!("{:?}", asked(&url).await);
    tokio::time::sleep(Duration::from_secs(600)).await;
}
