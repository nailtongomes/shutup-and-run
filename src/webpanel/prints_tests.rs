use super::super::mcp::tests::{access, legacy, tool};
use super::super::tests::{admin, call as page, temp_dir, Call};
use super::*;
use std::io::Read;
use std::sync::atomic::{AtomicUsize, Ordering};
use tokio::io::{AsyncReadExt, AsyncWriteExt};

const TOKEN: &str = "TOKEN-ONE-0123456789";
const WIDTH: usize = 70;
const HEIGHT: usize = 40;
const OLD: [u8; 3] = [10, 20, 30];
const WINDOW: [u8; 3] = [200, 100, 50];

/// A raw rectangle of one colour, in the picture the reader asks for.
fn rect(x: usize, y: usize, w: usize, h: usize, [r, g, b]: [u8; 3]) -> Vec<u8> {
    let mut out = Vec::new();
    for n in [x, y, w, h] {
        out.extend((n as u16).to_be_bytes());
    }
    out.extend([0; 4]);
    out.extend([r, g, b, 9].repeat(w * h));
    out
}

/// What the browser's side sends, unframed: it is read as the filter of a
/// watched screen does, which ends on anything it does not know.
async fn heard(from: &mut (impl tokio::io::AsyncRead + Unpin), held: &mut Vec<u8>) -> Vec<u8> {
    let mut chunk = [0u8; 512];
    loop {
        if let Some((opcode, payload, used)) = crate::viewonly::parse_frame(held).unwrap() {
            held.drain(..used);
            assert_eq!(opcode, 2);
            return payload;
        }
        let n = from.read(&mut chunk).await.unwrap();
        if n == 0 {
            return Vec::new();
        }
        held.extend_from_slice(&chunk[..n]);
    }
}

/// `message` in frames of `size`, with a ping in between.
fn framed(message: &[u8], size: usize) -> Vec<u8> {
    let mut out = vec![0x89, 2, b'h', b'i'];
    for part in message.chunks(size) {
        if part.len() < 126 {
            out.extend([0x82, part.len() as u8]);
        } else {
            out.extend([0x82, 126]);
            out.extend((part.len() as u16).to_be_bytes());
        }
        out.extend_from_slice(part);
    }
    out
}

/// A server with screens: job `a1`'s and the desktop show the old screen
/// first and then a window; `locked` asks for a password, `bad` sends a
/// rectangle outside its screen, `b1` has no screen. It counts the screens
/// it opened, and fails on anything but a request for the picture.
async fn server() -> (u16, Arc<AtomicUsize>) {
    let opened = Arc::new(AtomicUsize::new(0));
    let count = opened.clone();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let port = listener.local_addr().unwrap().port();
    tokio::spawn(async move {
        while let Ok((mut tcp, _)) = listener.accept().await {
            let count = count.clone();
            tokio::spawn(async move {
                let (head, _) = crate::screen::read_head(&mut tcp).await?;
                assert!(head.contains(TOKEN));
                let path = head.split(' ').nth(1)?.to_string();
                if !path.ends_with("/websockify") {
                    let (status, body) = if path.contains("/b1/") {
                        (
                            "404 Not Found",
                            r#"{"code":"SCREEN_NOT_AVAILABLE","error":"NEVER at 203.0.113.9"}"#,
                        )
                    } else {
                        ("200 OK", "{}")
                    };
                    let answer = format!("HTTP/1.1 {status}\r\nContent-Type: application/json\r\nContent-Length: {}\r\nConnection: close\r\n\r\n{body}", body.len());
                    tcp.write_all(answer.as_bytes()).await.ok()?;
                    return Some(());
                }
                count.fetch_add(1, Ordering::SeqCst);
                let (mut from, mut to) = tcp.split();
                let mut held = Vec::new();
                // The version comes with the head, in one packet.
                let mut first =
                    b"HTTP/1.1 101 Switching Protocols\r\nUpgrade: websocket\r\n\r\n".to_vec();
                first.extend(framed(b"RFB 003.008\n", 5));
                to.write_all(&first).await.ok()?;
                assert_eq!(heard(&mut from, &mut held).await, b"RFB 003.008\n");
                if path.contains("/locked/") {
                    to.write_all(&framed(&[1, 2], 9)).await.ok()?;
                    return Some(());
                }
                to.write_all(&framed(&[2, 2, 1], 9)).await.ok()?;
                assert_eq!(heard(&mut from, &mut held).await, [1]);
                to.write_all(&framed(&[0; 4], 3)).await.ok()?;
                assert_eq!(heard(&mut from, &mut held).await, [1]);
                let mut init = Vec::new();
                init.extend((WIDTH as u16).to_be_bytes());
                init.extend((HEIGHT as u16).to_be_bytes());
                init.extend([0; 16]);
                init.extend([0, 0, 0, 4]);
                init.extend(b"name");
                to.write_all(&framed(&init, 7)).await.ok()?;
                assert_eq!(heard(&mut from, &mut held).await[0], 0);
                assert_eq!(heard(&mut from, &mut held).await, [2, 0, 0, 1, 0, 0, 0, 0]);
                let asked = heard(&mut from, &mut held).await;
                assert_eq!(asked, [3, 0, 0, 0, 0, 0, 0, WIDTH as u8, 0, HEIGHT as u8]);
                // A bell, a clipboard, a palette, and the old screen in two.
                let mut told = vec![2, 3, 0, 0, 0, 0, 0, 0, 2, b'o', b'k'];
                told.extend([1, 0, 0, 0, 0, 1, 0, 0, 0, 0, 0, 0]);
                told.extend([0, 0, 0, 1]);
                if path.contains("/bad/") {
                    told.extend(rect(1, 0, WIDTH, 1, OLD));
                } else {
                    told.extend(rect(0, 0, WIDTH, 15, OLD));
                    told.extend([0, 0, 0, 1]);
                    told.extend(rect(0, 15, WIDTH, HEIGHT - 15, OLD));
                }
                to.write_all(&framed(&told, 1000)).await.ok()?;
                // Asked for what changed: the window that opened.
                if heard(&mut from, &mut held).await.get(1) == Some(&1) {
                    let mut told = vec![0, 0, 0, 1];
                    told.extend(rect(20, 10, 30, 12, WINDOW));
                    to.write_all(&framed(&told, 77)).await.ok()?;
                }
                // Then a screen that is still: nothing but requests came.
                while let [3, 1, ..] = heard(&mut from, &mut held).await[..] {}
                Some(())
            });
        }
    });
    (port, opened)
}

/// A Linux server and a Windows one at that stub, and the owner's key.
async fn panel(name: &str) -> (Arc<Web>, PathBuf, Arc<AtomicUsize>, String, String) {
    let (port, opened) = server().await;
    let dir = temp_dir(name);
    let server = |name: &str| json!({"name": name, "url": format!("http://127.0.0.1:{port}"), "token": TOKEN});
    std::fs::write(
        dir.join("monitor.json"),
        json!({"servers": [server("box"), server("win")]}).to_string(),
    )
    .unwrap();
    // No name for screens: a picture needs none.
    let web = Web::open(
        Monitor::open(&dir, None).unwrap(),
        &dir,
        parse_trust("private").unwrap(),
        None,
    )
    .unwrap();
    let job = |id: &str| json!({"id": id, "job_key": format!("Acme_{id}"), "phase": "running"});
    let jobs = ["a1", "b1", "locked", "bad"].map(job);
    web.monitor.set_reading("box", json!({"jobs": jobs}));
    web.monitor
        .set_upcoming("box", json!({"slots_total": 4}), json!({"repeats": []}));
    web.monitor.set_reading("win", json!({"jobs": [job("w1")]}));
    web.monitor.set_upcoming(
        "win",
        json!({"slots_total": 4, "desktop": true}),
        json!({"repeats": []}),
    );
    let session = admin(&web).await;
    let (_, _, made, _) = page(
        &web,
        Call::post("/api/web/agents", json!({"label": "Ops"})).cookie(&session),
    )
    .await;
    let key = made["key"].as_str().unwrap().to_string();
    (web, dir, opened, session, key)
}

fn path_of(out: &Value) -> String {
    let link = out["link"].as_str().unwrap();
    let path = link.strip_prefix("https://panel.example.com").unwrap();
    assert!(path.starts_with("/p/") && path.len() == 3 + 64, "{link}");
    path.to_string()
}

/// The pixels of a PNG as this writes them: width, height, colours.
fn pixels(png: &[u8]) -> (usize, usize, Vec<[u8; 3]>) {
    let mut rest = png.strip_prefix(b"\x89PNG\r\n\x1a\n").unwrap();
    let mut parts = HashMap::new();
    while !rest.is_empty() {
        let size = u32::from_be_bytes(rest[..4].try_into().unwrap()) as usize;
        let (body, sum) = rest[4..].split_at(4 + size);
        let mut crc = flate2::Crc::new();
        crc.update(body);
        assert_eq!(sum[..4], crc.sum().to_be_bytes());
        parts.insert(body[..4].to_vec(), body[4..].to_vec());
        rest = &sum[4..];
    }
    let head = &parts[&b"IHDR"[..]];
    let n = |at: usize| u32::from_be_bytes(head[at..at + 4].try_into().unwrap()) as usize;
    let (w, h) = (n(0), n(4));
    let mut raw = Vec::new();
    flate2::read::ZlibDecoder::new(&parts[&b"IDAT"[..]][..])
        .read_to_end(&mut raw)
        .unwrap();
    assert_eq!(raw.len(), (w * 3 + 1) * h);
    let colours = raw
        .chunks_exact(w * 3 + 1)
        .flat_map(|row| row[1..].as_chunks::<3>().0.to_vec())
        .collect();
    (w, h, colours)
}

#[tokio::test]
async fn a_picture_shows_the_window_that_opened_and_only_once() {
    let (web, dir, _, _, key) = panel("prints-once").await;
    let out = tool(&web, &key, "screenshot", json!({"id": "a1"}))
        .await
        .unwrap();
    assert_eq!(out["size"], format!("{WIDTH}x{HEIGHT}"));
    assert_eq!(out["server"], "box");
    let path = path_of(&out);
    // Opened by a chat app's preview, as often as it wants: still there, and
    // the page says nothing of the job.
    for _ in 0..3 {
        let (status, headers, _, text) = page(&web, Call::get(&path)).await;
        assert_eq!(status, StatusCode::OK);
        assert_eq!(headers[header::CACHE_CONTROL], "no-store");
        assert!(text.contains("/print.js"));
        assert!(!text.contains("box") && !text.contains("Acme"));
    }
    let (status, headers, seen, _) = page(&web, Call::post(&path, json!({}))).await;
    assert_eq!(status, StatusCode::OK);
    assert_eq!(headers[header::CACHE_CONTROL], "no-store");
    assert_eq!(
        (&seen["server"], &seen["job"]),
        (&json!("box"), &json!("Acme_a1"))
    );
    use base64::Engine;
    let png = base64::engine::general_purpose::STANDARD
        .decode(seen["png"].as_str().unwrap())
        .unwrap();
    let (w, h, colours) = pixels(&png);
    assert_eq!((w, h), (WIDTH, HEIGHT));
    for (i, colour) in colours.iter().enumerate() {
        let (x, y) = (i % w, i / w);
        let window = (20..50).contains(&x) && (10..22).contains(&y);
        assert_eq!(*colour, if window { WINDOW } else { OLD }, "{x},{y}");
    }
    // Seen: gone, and it says so.
    let (status, _, _, text) = page(&web, Call::get(&path)).await;
    assert_eq!(status, StatusCode::GONE);
    assert!(text.contains("já foi visto"));
    let (status, ..) = page(&web, Call::post(&path, json!({}))).await;
    assert_eq!(status, StatusCode::GONE);
    let log = access(&dir);
    assert!(log.contains("mcp:screenshot:box/a1:") && log.contains("print_seen"));
    assert!(!log.contains(&path[3..]));
    // Nothing of it on the disk.
    for file in std::fs::read_dir(&dir).unwrap() {
        let body = std::fs::read(file.unwrap().path()).unwrap();
        assert!(!body.windows(4).any(|w| w == b"\x89PNG"));
    }
}

#[tokio::test]
async fn a_windows_server_shows_its_desktop_by_its_name_or_by_a_job() {
    let (web, _, opened, _, key) = panel("prints-desktop").await;
    for asked in [json!({"server": "win"}), json!({"id": "w1"})] {
        let out = tool(&web, &key, "screenshot", asked).await.unwrap();
        assert_eq!(out["shows"], "the server's whole desktop");
        let (status, _, seen, _) = page(&web, Call::post(&path_of(&out), json!({}))).await;
        assert_eq!((status, &seen["server"]), (StatusCode::OK, &json!("win")));
    }
    assert_eq!(opened.load(Ordering::SeqCst), 2);
    for (asked, says) in [
        (json!({"server": "box"}), "only a Windows server"),
        (json!({"server": "nowhere"}), "server"),
        (json!({}), "one of them"),
        (json!({"id": "w1", "server": "win"}), "one of them"),
        (json!({"id": "gone"}), "no such job"),
        (json!({"id": "../x"}), "whole id"),
        (json!({"id": "b1"}), "SCREEN_NOT_AVAILABLE"),
        (json!({"id": "locked"}), "password"),
        (json!({"id": "bad"}), "not VNC"),
    ] {
        let why = tool(&web, &key, "screenshot", asked).await.unwrap_err();
        assert!(why.contains(says), "{why}");
        assert!(
            !why.contains("NEVER") && !why.contains("127.0.0.1"),
            "{why}"
        );
    }
}

#[tokio::test]
async fn a_picture_is_the_owners_and_goes_with_the_time_or_the_tick() {
    let (web, dir, opened, session, key) = panel("prints-right").await;
    let agents = |web: &Arc<Web>| {
        let (web, session) = (web.clone(), session.clone());
        async move {
            page(&web, Call::get("/api/web/agents").cookie(&session))
                .await
                .2
        }
    };
    let id = agents(&web).await["agents"][0]["id"]
        .as_str()
        .unwrap()
        .to_string();
    // On by default, for a key of before it too: nothing is in its file.
    assert_eq!(agents(&web).await["agents"][0]["acts"]["print"], true);
    let file = std::fs::read_to_string(dir.join("web-agents.json")).unwrap();
    assert!(!file.contains("acts"), "{file}");

    // Its time is over.
    let out = tool(&web, &key, "screenshot", json!({"id": "a1"}))
        .await
        .unwrap();
    let path = path_of(&out);
    let now = crate::status::now_unix();
    web.prints.sweep(now + PRINT_SECS - 5);
    assert_eq!(page(&web, Call::get(&path)).await.0, StatusCode::OK);
    web.prints.sweep(now + PRINT_SECS + 5);
    assert_eq!(page(&web, Call::get(&path)).await.0, StatusCode::GONE);

    // The tick goes: the tool, and the link not seen yet.
    let out = tool(&web, &key, "screenshot", json!({"id": "a1"}))
        .await
        .unwrap();
    let form = json!({"id": id, "logs": false, "acts": {"print": false}});
    let off = Call::post("/api/web/agents/permissions", form).cookie(&session);
    assert_eq!(page(&web, off).await.0, StatusCode::OK);
    let (status, ..) = page(&web, Call::post(&path_of(&out), json!({}))).await;
    assert_eq!(status, StatusCode::GONE);
    let listed = legacy(&web, &key, "tools/list", json!({})).await;
    assert!(!format!("{listed:?}").contains("screenshot"));
    let before = opened.load(Ordering::SeqCst);

    // A client's key never has it, whatever its link allows.
    let can = json!({"logs": true, "screen": true, "control": true, "cancel": true, "advance": true, "rerun": true});
    let made = page(
        &web,
        Call::post(
            "/api/web/shares",
            json!({"label": "Acme", "prefixes": ["Acme_"], "can": can}),
        )
        .cookie(&session),
    )
    .await
    .2;
    let made = page(
        &web,
        Call::post(
            "/api/web/agents",
            json!({"label": "Theirs", "link": made["share"]["id"]}),
        )
        .cookie(&session),
    )
    .await
    .2;
    let theirs = made["key"].as_str().unwrap_or_else(|| panic!("{made}"));
    let listed = format!("{:?}", legacy(&web, theirs, "tools/list", json!({})).await);
    assert!(listed.contains("job_screen") && !listed.contains("screenshot"));
    for key in [&key, theirs] {
        let answer = legacy(
            &web,
            key,
            "tools/call",
            json!({"name": "screenshot", "arguments": {"id": "a1"}}),
        )
        .await;
        assert!(format!("{answer:?}").contains("Unknown tool"));
    }
    assert_eq!(opened.load(Ordering::SeqCst), before);
}

#[tokio::test]
async fn a_wrong_link_counts_and_only_the_page_presses_the_button() {
    let (web, _, _, _, key) = panel("prints-wrong").await;
    let out = tool(&web, &key, "screenshot", json!({"server": "win"}))
        .await
        .unwrap();
    let path = path_of(&out);
    let wrong = format!("/p/{}", "0".repeat(64));
    for _ in 0..MAX_FAILURES {
        assert_eq!(page(&web, Call::get(&wrong)).await.0, StatusCode::NOT_FOUND);
    }
    assert_eq!(
        page(&web, Call::get(&wrong)).await.0,
        StatusCode::TOO_MANY_REQUESTS
    );
    // A request that is not of the page does not use the right one up, and the right
    // one is not held.
    let mut foreign = Call::post(&path, json!({}));
    foreign.origin = false;
    assert_eq!(page(&web, foreign).await.0, StatusCode::FORBIDDEN);
    assert_eq!(
        page(&web, Call::post(&path, json!({}))).await.0,
        StatusCode::OK
    );
}

#[test]
fn the_oldest_pictures_go_when_there_are_too_many() {
    let prints = Prints::default();
    let print = |n: usize, size: usize| Print {
        id: n.to_string(),
        sha256: n.to_string(),
        by: "a".into(),
        taken: 0,
        server: "box".into(),
        job: None,
        png: Some(vec![0; size]),
    };
    let waiting = || -> Vec<String> {
        let list = prints.list.lock().unwrap();
        let live = list.iter().filter(|p| p.png.is_some());
        live.map(|p| p.id.clone()).collect()
    };
    for n in 0..4 {
        prints.keep(print(n, MAX_BYTES / 3));
    }
    assert_eq!(waiting(), ["1", "2", "3"]);
    prints.keep(print(4, MAX_BYTES));
    assert_eq!(waiting(), ["4"]);
    for n in 5..5 + KEPT {
        prints.keep(print(n, 1));
    }
    assert_eq!(prints.list.lock().unwrap().len(), KEPT);
}
