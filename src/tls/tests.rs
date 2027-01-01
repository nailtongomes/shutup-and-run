use super::*;

/// A self-signed certificate for `name` that expires in `days`, made
/// by the `openssl` program in `dir` as `NAME.crt` and `NAME.key`;
/// `None` where there is no `openssl` (the test then says so and
/// passes).
pub(crate) fn make_cert(
    dir: &Path,
    file: &str,
    name: &str,
    days: i32,
) -> Option<(PathBuf, PathBuf)> {
    let cert = dir.join(format!("{file}.crt"));
    let key = dir.join(format!("{file}.key"));
    let ok = std::process::Command::new("openssl")
        .args([
            "req",
            "-x509",
            "-newkey",
            "ec",
            "-pkeyopt",
            "ec_paramgen_curve:prime256v1",
            "-nodes",
        ])
        .arg("-days")
        .arg(days.to_string())
        .arg("-subj")
        .arg(format!("/CN={name}"))
        .arg("-addext")
        .arg(format!("subjectAltName=DNS:{name},IP:127.0.0.1"))
        .arg("-keyout")
        .arg(&key)
        .arg("-out")
        .arg(&cert)
        .stdout(std::process::Stdio::null())
        .stderr(std::process::Stdio::null())
        .status()
        .is_ok_and(|s| s.success());
    if !ok {
        eprintln!("no openssl here: TLS test skipped");
        return None;
    }
    Some((cert, key))
}

pub(crate) fn temp_dir(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "sar-tls-{name}-{}-{}",
        std::process::id(),
        now_unix()
    ));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

#[test]
fn the_expiry_is_read_from_the_certificate() {
    let dir = temp_dir("expiry");
    let Some((cert, _)) = make_cert(&dir, "a", "relay.example.com", 30) else {
        return;
    };
    let pem = std::fs::read(&cert).unwrap();
    let der = CertificateDer::from_pem_slice(&pem).unwrap();
    let left = not_after(der.as_ref()).unwrap() - now_unix();
    assert!((29 * 86_400..=31 * 86_400).contains(&left), "{left}");
    assert_eq!(not_after(b"\x30\x03\x02\x01\x01"), None);
    assert_eq!(not_after(b""), None);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_pair_that_does_not_load_keeps_the_one_in_use() {
    let dir = temp_dir("keep");
    let Some((a_cert, a_key)) = make_cert(&dir, "a", "relay.example.com", 30) else {
        return;
    };
    let (b_cert, b_key) = make_cert(&dir, "b", "relay.example.com", 60).unwrap();
    let cert = dir.join("fullchain.pem");
    let key = dir.join("privkey.pem");
    std::fs::copy(&a_cert, &cert).unwrap();
    std::fs::copy(&a_key, &key).unwrap();
    let server = Server::open(&cert, &key).unwrap();
    let first = server.fingerprint();
    assert_eq!(server.reload(), None, "nothing changed");

    // Half a renewal: the new certificate, the old key.
    std::fs::copy(&b_cert, &cert).unwrap();
    let line = server.reload().unwrap();
    assert!(line.contains("kept the certificate in use"), "{line}");
    assert_eq!(server.fingerprint(), first);
    assert_eq!(
        server.reload(),
        None,
        "the same failed pair is not tried again"
    );

    // The rest of it.
    std::fs::copy(&b_key, &key).unwrap();
    let line = server.reload().unwrap();
    assert!(line.contains("certificate reloaded"), "{line}");
    assert_ne!(server.fingerprint(), first);
    assert!(server.days_left() >= 58);

    // Garbage in place of both: still the last good one.
    let good = server.fingerprint();
    std::fs::write(&cert, "not a certificate").unwrap();
    assert!(server.reload().unwrap().contains("kept"));
    assert_eq!(server.fingerprint(), good);
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_expired_certificate_is_refused() {
    let dir = temp_dir("expired");
    let Some((cert, key)) = make_cert(&dir, "a", "relay.example.com", 30) else {
        return;
    };
    assert!(load(&cert, &key, now_unix()).is_ok());
    let Err(e) = load(&cert, &key, now_unix() + 31 * 86_400) else {
        panic!("an expired certificate loaded");
    };
    assert!(e.contains("expired"), "{e}");
    let _ = std::fs::remove_dir_all(&dir);
}

/// As certbot lays them out: `live/NAME/fullchain.pem` and
/// `privkey.pem` are links into `archive/NAME/`, and a renewal writes
/// `fullchain2.pem` and `privkey2.pem` there and moves the links.
#[cfg(unix)]
#[test]
fn a_renewal_by_certbot_is_read_through_its_links() {
    use std::os::unix::fs::symlink;
    let dir = temp_dir("certbot");
    let Some((a_cert, a_key)) = make_cert(&dir, "a", "relay.example.com", 30) else {
        return;
    };
    let (b_cert, b_key) = make_cert(&dir, "b", "relay.example.com", 90).unwrap();
    let archive = dir.join("archive/relay.example.com");
    let live = dir.join("live/relay.example.com");
    std::fs::create_dir_all(&archive).unwrap();
    std::fs::create_dir_all(&live).unwrap();
    std::fs::copy(&a_cert, archive.join("fullchain1.pem")).unwrap();
    std::fs::copy(&a_key, archive.join("privkey1.pem")).unwrap();
    // The same size and second as the first: only the link tells.
    std::fs::copy(&b_cert, archive.join("fullchain2.pem")).unwrap();
    std::fs::copy(&b_key, archive.join("privkey2.pem")).unwrap();
    let link = |name: &str, n: u8| {
        let tmp = live.join(format!("{name}.new"));
        let _ = std::fs::remove_file(&tmp);
        symlink(
            format!("../../archive/relay.example.com/{name}{n}.pem"),
            &tmp,
        )
        .unwrap();
        std::fs::rename(&tmp, live.join(format!("{name}.pem"))).unwrap();
    };
    link("fullchain", 1);
    link("privkey", 1);
    let server = Server::open(&live.join("fullchain.pem"), &live.join("privkey.pem")).unwrap();
    let first = server.fingerprint();
    link("fullchain", 2);
    link("privkey", 2);
    let line = server.reload().unwrap();
    assert!(line.contains("reloaded"), "{line}");
    assert_ne!(server.fingerprint(), first);
    assert!(server.days_left() >= 88);
    let _ = std::fs::remove_dir_all(&dir);
}

/// An authority and a certificate it signed for `relay.test` and
/// 127.0.0.1: `(fullchain, key, authority)`.
fn make_authority(dir: &Path) -> Option<(PathBuf, PathBuf, PathBuf)> {
    let run = |args: &[&str]| {
        std::process::Command::new("openssl")
            .args(args)
            .current_dir(dir)
            .stdout(std::process::Stdio::null())
            .stderr(std::process::Stdio::null())
            .status()
            .is_ok_and(|s| s.success())
    };
    let ec = [
        "-newkey",
        "ec",
        "-pkeyopt",
        "ec_paramgen_curve:prime256v1",
        "-nodes",
    ];
    std::fs::write(
        dir.join("ext"),
        "subjectAltName=DNS:relay.test,IP:127.0.0.1\nextendedKeyUsage=serverAuth\n",
    )
    .ok()?;
    let ok = run(&[
        &["req", "-x509"][..],
        &ec,
        &[
            "-days",
            "30",
            "-subj",
            "/CN=test-authority",
            "-addext",
            "basicConstraints=critical,CA:TRUE",
            "-addext",
            "keyUsage=critical,keyCertSign,cRLSign",
            "-keyout",
            "ca.key",
            "-out",
            "ca.crt",
        ],
    ]
    .concat())
        && run(&[
            &["req", "-new"][..],
            &ec,
            &[
                "-subj",
                "/CN=relay.test",
                "-keyout",
                "leaf.key",
                "-out",
                "leaf.csr",
            ],
        ]
        .concat())
        && run(&[
            "x509",
            "-req",
            "-in",
            "leaf.csr",
            "-CA",
            "ca.crt",
            "-CAkey",
            "ca.key",
            "-CAcreateserial",
            "-days",
            "20",
            "-extfile",
            "ext",
            "-out",
            "leaf.crt",
        ]);
    if !ok {
        eprintln!("no openssl here: TLS test skipped");
        return None;
    }
    let mut chain = std::fs::read(dir.join("leaf.crt")).ok()?;
    chain.extend(std::fs::read(dir.join("ca.crt")).ok()?);
    std::fs::write(dir.join("fullchain.pem"), chain).ok()?;
    Some((
        dir.join("fullchain.pem"),
        dir.join("leaf.key"),
        dir.join("ca.crt"),
    ))
}

#[tokio::test]
async fn a_pinned_authority_checks_the_chain_and_the_name() {
    let dir = temp_dir("authority");
    let Some((chain, key, authority)) = make_authority(&dir) else {
        return;
    };
    let server = Server::open(&chain, &key).unwrap();
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let addr = listener.local_addr().unwrap();
    tokio::spawn(async move {
        loop {
            let (tcp, _) = listener.accept().await.unwrap();
            let _ = server.accept(tcp).await;
        }
    });
    let ca = crate::cert::fingerprint_file(&authority).unwrap();
    let dial = |name: String, pin: Option<String>| async move {
        let tcp = TcpStream::connect(addr).await.unwrap();
        connect(tcp, &name, pin.as_deref()).await.map(|_| ())
    };
    // The authority pinned: by address or by the name it signed.
    dial(addr.to_string(), Some(ca.clone())).await.unwrap();
    dial(format!("relay.test:{}", addr.port()), Some(ca.clone()))
        .await
        .unwrap();
    // Another name, under the same authority: refused.
    let e = dial(format!("other.test:{}", addr.port()), Some(ca.clone()))
        .await
        .unwrap_err();
    assert!(e.contains(CERTIFICATE_REFUSED), "{e}");
    // Not pinned: a private authority is not one Mozilla trusts.
    let e = dial(addr.to_string(), None).await.unwrap_err();
    assert!(e.contains(CERTIFICATE_REFUSED), "{e}");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_host_is_taken_from_the_address() {
    assert_eq!(host_of("relay.example.com:7000"), "relay.example.com");
    assert_eq!(host_of("[::1]:7000"), "::1");
    assert_eq!(host_of("203.0.113.7:8080"), "203.0.113.7");
}
