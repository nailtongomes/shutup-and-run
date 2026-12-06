//! TLS of internet sharing (0.2.46): the relay's two ports, and the PCs and
//! the monitor that dial them. `rustls` with `ring`, as the rest of the
//! program.
//!
//! The relay reads its certificate from PEM files (`--tls-cert`,
//! `--tls-key`), usually Let's Encrypt's `fullchain.pem` and `privkey.pem`,
//! and reads them again when they change (`Server::reload`): a renewal
//! needs no restart, and a pair that does not load, or has expired, leaves
//! the one in use in place. A PC trusts the certificates Mozilla trusts
//! (`webpki-roots`, built in: nothing to install on the PC), or one
//! certificate pinned by its SHA-256, for a self-signed one. Never a
//! fallback to plain TCP: the PC's `relay_tls` and the relay's `--plain`
//! are each said once, and a handshake that fails is a failure.

use rustls::pki_types::pem::PemObject;
use rustls::pki_types::{CertificateDer, PrivateKeyDer, ServerName};
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime};
use tokio::io::{AsyncRead, AsyncWrite};
use tokio::net::TcpStream;

/// A connection, plain or TLS: what the relay and the PC read lines from
/// and splice.
pub(crate) trait Io: AsyncRead + AsyncWrite + Unpin + Send {}
impl<T: AsyncRead + AsyncWrite + Unpin + Send> Io for T {}
pub(crate) type Stream = Box<dyn Io>;

/// The most a TLS handshake may take, on either side. A client that opens
/// the port and says nothing holds a descriptor no longer than this.
pub(crate) const HANDSHAKE: Duration = Duration::from_secs(10);
/// How often the relay looks at its certificate's files.
pub(crate) const RELOAD_EVERY: Duration = Duration::from_secs(10 * 60);
/// Under this many days left, the relay says so once a day, and the
/// monitor shows it.
pub(crate) const EXPIRES_SOON_DAYS: i64 = 14;

fn provider() -> Arc<rustls::crypto::CryptoProvider> {
    Arc::new(rustls::crypto::ring::default_provider())
}

fn now_unix() -> i64 {
    SystemTime::now()
        .duration_since(SystemTime::UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0)
}

// ---------------------------------------------------------------------------
// The relay

/// What identifies the files' contents without reading them: the real path
/// (certbot's `live/` names are links into `archive/`, and a renewal points
/// them at new files), the time of the last change and the size.
type Stamp = Vec<(Option<PathBuf>, Option<SystemTime>, u64, Option<Vec<u8>>)>;

fn stamp(paths: &[&Path]) -> Stamp {
    paths
        .iter()
        .map(|path| {
            let meta = std::fs::metadata(path).ok();
            // The content's hash too: two writes within one tick of the
            // clock, of the same length, are not the same pair.
            let digest = std::fs::read(path).ok().map(|bytes| {
                use sha2::{Digest, Sha256};
                Sha256::digest(&bytes).to_vec()
            });
            (
                std::fs::canonicalize(path).ok(),
                meta.as_ref().and_then(|m| m.modified().ok()),
                meta.map(|m| m.len()).unwrap_or(0),
                digest,
            )
        })
        .collect()
}

struct Loaded {
    config: Arc<rustls::ServerConfig>,
    not_after: i64,
    fingerprint: String,
}

/// The certificate and key in `cert` and `key`, checked: the chain has a
/// certificate, it has not expired, and the key is its key.
fn load(cert: &Path, key: &Path, now: i64) -> Result<Loaded, String> {
    let chain = CertificateDer::pem_file_iter(cert)
        .map_err(|e| format!("{}: {e}", cert.display()))?
        .collect::<Result<Vec<_>, _>>()
        .map_err(|e| format!("{}: {e}", cert.display()))?;
    let leaf = chain
        .first()
        .ok_or_else(|| format!("{}: no certificate in it", cert.display()))?;
    let not_after = not_after(leaf.as_ref())
        .ok_or_else(|| format!("{}: cannot read when it expires", cert.display()))?;
    if not_after <= now {
        return Err(format!(
            "{}: expired on {}",
            cert.display(),
            crate::status::unix_to_iso(not_after)
        ));
    }
    let fingerprint = crate::cert::fingerprint_der(leaf.as_ref());
    // The key's file is never named in a message with what is in it.
    let private =
        PrivateKeyDer::from_pem_file(key).map_err(|e| format!("{}: {e}", key.display()))?;
    let provider = provider();
    let signing = provider
        .key_provider
        .load_private_key(private.clone_key())
        .map_err(|e| format!("{}: {e}", key.display()))?;
    rustls::sign::CertifiedKey::new(chain.clone(), signing)
        .keys_match()
        .map_err(|_| format!("{} is not the key of {}", key.display(), cert.display()))?;
    let config = rustls::ServerConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?
        .with_no_client_auth()
        .with_single_cert(chain, private)
        .map_err(|e| format!("{}: {e}", cert.display()))?;
    Ok(Loaded {
        config: Arc::new(config),
        not_after,
        fingerprint,
    })
}

/// The relay's certificate.
pub(crate) struct Server {
    cert: PathBuf,
    key: PathBuf,
    current: Mutex<Loaded>,
    /// The files as they were last read, and whether that read failed: a
    /// failed pair is tried again when the files change again, not every
    /// ten minutes.
    seen: Mutex<(Stamp, bool)>,
}

impl Server {
    /// Reads the certificate, or says why it cannot: the relay then does
    /// not start.
    pub(crate) fn open(cert: &Path, key: &Path) -> Result<Arc<Server>, String> {
        let seen = stamp(&[cert, key]);
        let loaded = load(cert, key, now_unix())?;
        Ok(Arc::new(Server {
            cert: cert.to_path_buf(),
            key: key.to_path_buf(),
            current: Mutex::new(loaded),
            seen: Mutex::new((seen, false)),
        }))
    }

    pub(crate) fn fingerprint(&self) -> String {
        self.current.lock().unwrap().fingerprint.clone()
    }

    /// When the certificate in use expires, in unix seconds.
    pub(crate) fn not_after(&self) -> i64 {
        self.current.lock().unwrap().not_after
    }

    pub(crate) fn days_left(&self) -> i64 {
        (self.not_after() - now_unix()).div_euclid(86_400)
    }

    /// Reads the files again when they changed. A pair that loads takes the
    /// place of the one in use for the connections that follow; one that
    /// does not (half written, the wrong key, expired) changes nothing. The
    /// line to log, when there was something to say.
    pub(crate) fn reload(&self) -> Option<String> {
        let now = stamp(&[&self.cert, &self.key]);
        {
            let seen = self.seen.lock().unwrap();
            if seen.0 == now {
                return None;
            }
        }
        match load(&self.cert, &self.key, now_unix()) {
            Ok(loaded) => {
                let line = format!(
                    "relay: certificate reloaded, sha256 {}, expires {}",
                    loaded.fingerprint,
                    crate::status::unix_to_iso(loaded.not_after)
                );
                *self.current.lock().unwrap() = loaded;
                *self.seen.lock().unwrap() = (now, false);
                Some(line)
            }
            Err(e) => {
                *self.seen.lock().unwrap() = (now, true);
                Some(format!(
                    "relay: kept the certificate in use (expires {}): the new one does not load: {e}",
                    crate::status::unix_to_iso(self.not_after())
                ))
            }
        }
    }

    /// The TLS side of a connection just accepted, within `HANDSHAKE`.
    pub(crate) async fn accept(&self, tcp: TcpStream) -> Result<Stream, String> {
        let config = self.current.lock().unwrap().config.clone();
        let acceptor = tokio_rustls::TlsAcceptor::from(config);
        match tokio::time::timeout(HANDSHAKE, acceptor.accept(tcp)).await {
            Ok(Ok(stream)) => Ok(Box::new(stream)),
            Ok(Err(e)) => Err(e.to_string()),
            Err(_) => Err("no TLS handshake in 10s".to_string()),
        }
    }
}

/// Looks at the files every `RELOAD_EVERY`, or at once on `SIGHUP`
/// (`docker compose kill -s HUP relay`), and says once a day when the
/// certificate expires within `EXPIRES_SOON_DAYS`.
pub(crate) async fn reloading(server: Arc<Server>) {
    let mut warned_day = None;
    #[cfg(unix)]
    let mut hup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()).ok();
    loop {
        #[cfg(unix)]
        match hup.as_mut() {
            Some(hup) => {
                tokio::select! {
                    _ = tokio::time::sleep(RELOAD_EVERY) => {}
                    _ = hup.recv() => {}
                }
            }
            None => tokio::time::sleep(RELOAD_EVERY).await,
        }
        #[cfg(not(unix))]
        tokio::time::sleep(RELOAD_EVERY).await;
        if let Some(line) = server.reload() {
            println!("{line}");
        }
        let days = server.days_left();
        let today = now_unix().div_euclid(86_400);
        if days < EXPIRES_SOON_DAYS && warned_day != Some(today) {
            warned_day = Some(today);
            println!(
                "relay: the certificate expires in {days} day(s): is the renewal running? (docs/INTERNET.md, TLS)"
            );
        }
    }
}

// ---------------------------------------------------------------------------
// The PCs and the monitor

/// The certificate is accepted when its SHA-256 is the pinned one, whatever
/// it names: a self-signed certificate has no authority to check. Or when
/// the pinned one is an authority it presented, and the certificate is
/// signed by it and names the host dialed: a private authority, whose
/// certificates renew under the same pin. What it presented is kept, for
/// the monitor's page to say what changed.
#[derive(Debug)]
pub(crate) struct Pinned {
    want: String,
    seen: Arc<Mutex<Option<String>>>,
    provider: Arc<rustls::crypto::CryptoProvider>,
}

impl Pinned {
    pub(crate) fn new(want: &str, seen: Arc<Mutex<Option<String>>>) -> Pinned {
        Pinned {
            want: want.to_string(),
            seen,
            provider: provider(),
        }
    }
}

impl rustls::client::danger::ServerCertVerifier for Pinned {
    fn verify_server_cert(
        &self,
        end_entity: &CertificateDer<'_>,
        intermediates: &[CertificateDer<'_>],
        server_name: &ServerName<'_>,
        ocsp_response: &[u8],
        now: rustls::pki_types::UnixTime,
    ) -> Result<rustls::client::danger::ServerCertVerified, rustls::Error> {
        let got = crate::cert::fingerprint_der(end_entity.as_ref());
        let matches = !self.want.is_empty() && got == self.want;
        *self.seen.lock().expect("seen") = Some(got);
        if matches {
            return Ok(rustls::client::danger::ServerCertVerified::assertion());
        }
        let authority = intermediates.iter().position(|cert| {
            !self.want.is_empty() && crate::cert::fingerprint_der(cert.as_ref()) == self.want
        });
        let Some(at) = authority else {
            return Err(rustls::Error::InvalidCertificate(
                rustls::CertificateError::ApplicationVerificationFailure,
            ));
        };
        let mut roots = rustls::RootCertStore::empty();
        roots.add(intermediates[at].clone())?;
        rustls::client::WebPkiServerVerifier::builder_with_provider(
            Arc::new(roots),
            self.provider.clone(),
        )
        .build()
        .map_err(|e| rustls::Error::General(e.to_string()))?
        .verify_server_cert(
            end_entity,
            &intermediates[..at],
            server_name,
            ocsp_response,
            now,
        )
    }

    fn verify_tls12_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls12_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn verify_tls13_signature(
        &self,
        message: &[u8],
        cert: &CertificateDer<'_>,
        dss: &rustls::DigitallySignedStruct,
    ) -> Result<rustls::client::danger::HandshakeSignatureValid, rustls::Error> {
        rustls::crypto::verify_tls13_signature(
            message,
            cert,
            dss,
            &self.provider.signature_verification_algorithms,
        )
    }

    fn supported_verify_schemes(&self) -> Vec<rustls::SignatureScheme> {
        self.provider
            .signature_verification_algorithms
            .supported_schemes()
    }
}

/// What a client trusts: the certificate pinned by its SHA-256 (`AB:CD:...`),
/// or, without one, the authorities Mozilla trusts, for the name dialed.
pub(crate) fn client_config(pin: Option<&str>) -> Result<Arc<rustls::ClientConfig>, String> {
    let provider = provider();
    let builder = rustls::ClientConfig::builder_with_provider(provider)
        .with_safe_default_protocol_versions()
        .map_err(|e| e.to_string())?;
    let config = match pin {
        Some(pin) => builder
            .dangerous()
            .with_custom_certificate_verifier(Arc::new(Pinned::new(
                pin,
                Arc::new(Mutex::new(None)),
            )))
            .with_no_client_auth(),
        None => {
            let roots = rustls::RootCertStore {
                roots: webpki_roots::TLS_SERVER_ROOTS.to_vec(),
            };
            builder.with_root_certificates(roots).with_no_client_auth()
        }
    };
    Ok(Arc::new(config))
}

/// The host of `host:port` (`[::1]:7000` gives `::1`).
pub(crate) fn host_of(address: &str) -> &str {
    let host = address.rsplit_once(':').map_or(address, |(host, _)| host);
    host.trim_start_matches('[').trim_end_matches(']')
}

/// TLS over `tcp` to `address` (`host:port`), within `HANDSHAKE`. The error
/// says when it is the certificate that was refused.
pub(crate) async fn connect(
    tcp: TcpStream,
    address: &str,
    pin: Option<&str>,
) -> Result<Stream, String> {
    let name = ServerName::try_from(host_of(address).to_string())
        .map_err(|_| format!("{address}: not a host name for TLS"))?;
    let connector = tokio_rustls::TlsConnector::from(client_config(pin)?);
    match tokio::time::timeout(HANDSHAKE, connector.connect(name, tcp)).await {
        Ok(Ok(stream)) => Ok(Box::new(stream)),
        Ok(Err(e)) => Err(
            match e.get_ref().and_then(|e| e.downcast_ref::<rustls::Error>()) {
                Some(rustls::Error::InvalidCertificate(why)) => {
                    format!("{CERTIFICATE_REFUSED}: {why:?}")
                }
                _ => format!("TLS: {e}"),
            },
        ),
        Err(_) => Err("TLS: no handshake in 10s".to_string()),
    }
}

/// How an error of `connect` about the certificate begins.
pub(crate) const CERTIFICATE_REFUSED: &str = "the relay's certificate was refused";

// ---------------------------------------------------------------------------
// When a certificate expires

/// One DER element: its tag, its contents and what follows it.
fn der(input: &[u8]) -> Option<(u8, &[u8], &[u8])> {
    let (&tag, rest) = input.split_first()?;
    let (&first, mut rest) = rest.split_first()?;
    let len = if first < 0x80 {
        first as usize
    } else {
        let n = (first & 0x7f) as usize;
        if n == 0 || n > 4 || rest.len() < n {
            return None;
        }
        let len = rest[..n]
            .iter()
            .fold(0usize, |acc, b| (acc << 8) | *b as usize);
        rest = &rest[n..];
        len
    };
    (rest.len() >= len).then(|| (tag, &rest[..len], &rest[len..]))
}

/// The `notAfter` of an X.509 certificate's DER, in unix seconds.
pub(crate) fn not_after(cert: &[u8]) -> Option<i64> {
    let (0x30, cert, _) = der(cert)? else {
        return None;
    };
    let (0x30, tbs, _) = der(cert)? else {
        return None;
    };
    // [0] version, when there is one, then the serial number.
    let (tag, _, rest) = der(tbs)?;
    let items = if tag == 0xa0 { der(rest)?.2 } else { rest };
    let (_, _, items) = der(items)?; // signature algorithm
    let (_, _, items) = der(items)?; // issuer
    let (0x30, validity, _) = der(items)? else {
        return None;
    };
    let (_, _, rest) = der(validity)?; // notBefore
    let (tag, time, _) = der(rest)?;
    let text = std::str::from_utf8(time).ok()?.strip_suffix('Z')?;
    let full = match (tag, text.len()) {
        // UTCTime: YYMMDDHHMMSS, 1950 to 2049.
        (0x17, 12) => {
            let yy: u32 = text[..2].parse().ok()?;
            format!("{}{text}", if yy < 50 { "20" } else { "19" })
        }
        // GeneralizedTime: YYYYMMDDHHMMSS.
        (0x18, 14) => text.to_string(),
        _ => return None,
    };
    if !full.bytes().all(|b| b.is_ascii_digit()) {
        return None;
    }
    let iso = format!(
        "{}-{}-{}T{}:{}:{}Z",
        &full[..4],
        &full[4..6],
        &full[6..8],
        &full[8..10],
        &full[10..12],
        &full[12..14]
    );
    crate::status::iso_to_unix(&iso)
}

#[cfg(test)]
pub(crate) mod tests {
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
}
