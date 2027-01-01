use super::*;
use crate::mock::MockRuntime;

fn temp(name: &str) -> PathBuf {
    let dir = std::env::temp_dir().join(format!(
        "shutup-and-run-devx-{name}-{}-{}",
        std::process::id(),
        crate::launcher::random_id()
    ));
    std::fs::create_dir_all(&dir).unwrap();
    dir
}

fn settings(dir: &Path, extra: &str) -> Settings {
    Settings::from_toml_and_env(
        &format!(
            "token = \"test-token-value-ok\"\nmax_slots = 1\nallowlist = [\"hello-world\"]\n\
                 history_path = '{}'\nresource_profile = \"shared-pc\"\nmin_free_memory = \"0\"\n\
                 min_free_disk = \"0\"\nmax_job_memory = \"1g\"\n{extra}",
            dir.join("jobs.sqlite").display()
        ),
        &HashMap::new(),
    )
    .unwrap()
}

fn openssl_here() -> bool {
    certificate::openssl(&["version"], b"").is_ok_and(|(ok, _, _)| ok)
}

fn codes(out: &Out) -> Vec<String> {
    out.json["checks"]
        .as_array()
        .unwrap()
        .iter()
        .map(|c| c["code"].as_str().unwrap().to_string())
        .collect()
}

#[test]
fn version_is_the_build_and_nothing_is_hardcoded() {
    let v = version_json();
    assert_eq!(v["version"], env!("CARGO_PKG_VERSION"));
    assert_eq!(v["name"], "shutup-and-run");
    assert_eq!(v["platform"], std::env::consts::OS);
    assert_eq!(v["architecture"], std::env::consts::ARCH);
    assert_eq!(v["api_version"], "v1");
    assert!(matches!(v["runtime"].as_str(), Some("docker" | "wsl2")));
}

#[tokio::test]
async fn the_demo_runs_one_container_under_the_machines_rules_and_cleans_up() {
    let dir = temp("demo");
    let mock = Arc::new(MockRuntime::new());
    mock.exit_on_start(Some(0)).await;
    let runtime: Arc<dyn Runtime> = mock.clone();
    let cfg = settings(&dir, "");
    let before = std::fs::read_dir(&dir).unwrap().count();
    let out = demo(cfg.clone(), Some(runtime.clone()), "hello-world").await;
    assert_eq!(out.code, 0, "{}", out.text);
    assert_eq!(out.json["ok"], true);
    assert_eq!(
        codes(&out),
        vec![
            "IMAGE_OK",
            "ADMISSION_OK",
            "CONTAINER_OK",
            "LIMITS_OK",
            "CLEANUP_OK"
        ]
    );
    // The container carried the machine's limits and is gone.
    let spec = &mock.specs().await[0];
    assert_eq!(
        (spec.nano_cpus, spec.memory_bytes),
        (Some(1_000_000_000), Some(1 << 30))
    );
    assert!(mock.running_ids().await.is_empty());
    // The worker's own history was not written, and its folder is as it was.
    assert!(!cfg.history_path.exists());
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), before);

    // The demo does not get around the allowlist.
    let out = demo(cfg.clone(), Some(runtime.clone()), "docker.io/other/image").await;
    assert_eq!(out.code, EXIT_FAILED);
    assert_eq!(out.json["code"], "DEMO_IMAGE_NOT_ALLOWED");
    assert!(out.json["checks"][0]["fix"]
        .as_str()
        .unwrap()
        .contains("config set allowlist"));
    assert_eq!(mock.specs().await.len(), 1);

    // A container that fails, an image that does not start, a full machine.
    mock.exit_on_start(Some(3)).await;
    let out = demo(cfg.clone(), Some(runtime.clone()), "hello-world").await;
    assert_eq!(
        (out.code, out.json["code"].as_str()),
        (EXIT_FAILED, Some("DEMO_JOB_FAILED"))
    );
    mock.fail_start(true).await;
    let out = demo(cfg.clone(), Some(runtime.clone()), "hello-world").await;
    assert_eq!(out.json["code"], "DEMO_IMAGE_UNAVAILABLE");
    mock.fail_start(false).await;
    mock.seed_running("busy", 9_999_999_999).await;
    let out = demo(cfg, Some(runtime), "hello-world").await;
    assert_eq!(out.json["code"], "WORKER_BUSY");
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn the_preflight_checks_storage_and_the_allowlist_without_writing() {
    let dir = temp("preflight");
    let cfg = settings(&dir, "");
    let before = std::fs::read_dir(&dir).unwrap().count();
    assert!(storage_check(&cfg).ok);
    assert_eq!(std::fs::read_dir(&dir).unwrap().count(), before);
    let mut nowhere = cfg.clone();
    nowhere.history_path = PathBuf::from("/proc/nope/deeper/jobs.sqlite");
    let bad = storage_check(&nowhere);
    if cfg!(unix) {
        assert!(!bad.ok);
        assert_eq!(bad.code(), "STORAGE_NOT_WRITABLE");
    }
    assert_eq!(allowlist_check(&cfg).code(), "ALLOWLIST_OK");
    assert!(crate::cli::certificate_check(&cfg).is_none());
    let _ = std::fs::remove_dir_all(&dir);
}

/// A poll URL whose host answers and whose path is wrong is not "ok".
/// The probe carries no token and offers no slot.
#[tokio::test]
async fn the_preflight_reads_the_http_status_of_the_poll_url() {
    use axum::http::{HeaderMap, StatusCode};
    use std::sync::{Arc, Mutex};
    let seen: Arc<Mutex<Vec<(bool, serde_json::Value)>>> = Arc::default();
    let record = seen.clone();
    let poll = move |headers: HeaderMap, axum::Json(body): axum::Json<serde_json::Value>| {
        let record = record.clone();
        async move {
            let with_token = headers.contains_key("authorization");
            record.lock().unwrap().push((with_token, body));
            StatusCode::UNAUTHORIZED
        }
    };
    let app = axum::Router::new()
        .route("/poll", axum::routing::post(poll))
        .route(
            "/busy",
            axum::routing::post(|| async { StatusCode::TOO_MANY_REQUESTS }),
        );
    let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
    let base = format!("http://{}", listener.local_addr().unwrap());
    tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });

    let dir = temp("poll-status");
    let at = |path: &str| {
        let mut cfg = settings(&dir, "");
        cfg.poll_url = Some(format!("{base}{path}"));
        cfg.poll_token = settings(&dir, "").poll_token;
        cfg
    };
    let found = poll_check(&at("/poll?cpf=00000000000")).await;
    assert!(found.ok, "{found:?}");
    assert_eq!(found.code(), "POLL_OK");
    assert!(found.detail.contains("cpf=***") && !found.detail.contains("00000000000"));
    let seen = seen.lock().unwrap().clone();
    assert_eq!(seen.len(), 1);
    assert!(!seen[0].0, "the probe sent a token");
    assert_eq!(seen[0].1["free_slots"], 0);

    let wrong = poll_check(&at("/no-such-path?cpf=00000000000")).await;
    assert!(!wrong.ok);
    assert_eq!(wrong.code(), "POLL_HTTP_ERROR");
    assert!(wrong.detail.contains("HTTP 404") && !wrong.detail.contains("00000000000"));
    assert!(wrong.hint().contains("config set poll_url"));

    // The machine is fine and the endpoint is not: two separate answers.
    let ready = crate::cli::readiness(&[check("docker", true, "answers"), wrong.clone()]);
    assert_eq!(ready["worker_ready"], true);
    assert_eq!(ready["poll_endpoint_ok"], false);
    assert_eq!(ready["poll_endpoint"], "error");

    assert_eq!(poll_check(&at("/busy")).await.code(), "POLL_RATE_LIMITED");
    let mut none = settings(&dir, "");
    none.poll_url = None;
    let unset = poll_check(&none).await;
    assert_eq!(unset.code(), "POLL_URL_UNSET");
    let off = crate::cli::readiness(&[unset]);
    assert_eq!(off["poll_endpoint"], "disabled");
    assert!(off["poll_endpoint_ok"].is_null());

    // The doctor reads the same from what the service said.
    assert_eq!(
        crate::cli::http_status_in("poll returned 404 Not Found"),
        Some(404)
    );
    assert_eq!(crate::cli::http_status_in("error sending request"), None);
    let said = crate::cli::poll_answer_check("https://jobs.example/poll", 404, false);
    assert_eq!(
        (said.code().as_str(), said.soft),
        ("POLL_HTTP_ERROR", false)
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn a_signed_pdf_must_cover_the_whole_file() {
    // 0x30 0x03 + three bytes: the smallest DER structure, zero padded.
    let hole = "3003010203000000";
    let head = b"%PDF /ByteRange [0 0000000040 0000000058 0000000005] /C ".to_vec();
    assert_eq!(head.len(), 40 + 16);
    let mut pdf = b"%PDF-1.7 ......".to_vec();
    let lead = format!("/ByteRange [0 {:010} {:010} {:010}] /Contents ", 0, 0, 0);
    let start = pdf.len() + lead.len();
    let end = start + hole.len() + 2;
    let tail = b" >> %%EOF";
    pdf.extend_from_slice(
        format!(
            "/ByteRange [0 {start:010} {end:010} {:010}] /Contents ",
            tail.len()
        )
        .as_bytes(),
    );
    pdf.extend_from_slice(format!("<{hole}>").as_bytes());
    pdf.extend_from_slice(tail);
    let (covered, der) = split_signed_pdf(&pdf).unwrap();
    assert_eq!(der, vec![0x30, 0x03, 0x01, 0x02, 0x03]);
    assert_eq!(covered.len(), pdf.len() - hole.len() - 2);
    // Bytes added after the signed range are not covered: refused.
    let mut longer = pdf.clone();
    longer.extend_from_slice(b"extra page");
    assert!(split_signed_pdf(&longer)
        .unwrap_err()
        .contains("whole file"));
    assert!(split_signed_pdf(b"%PDF plain")
        .unwrap_err()
        .contains("not signed"));

    let logs = "noise\nDEMO_MOUNT=read-only\nDEMO_PDF_BEGIN\nJVBE\nRi0x\nDEMO_PDF_END\n";
    assert_eq!(pdf_from_logs(logs).unwrap(), b"%PDF-1");
    assert!(pdf_from_logs("DEMO_PDF_BEGIN\nJVBE").is_none());
}

#[test]
fn a_certificate_is_checked_before_it_is_kept_and_consent_is_asked() {
    if !openssl_here() {
        eprintln!("skipped: no openssl program");
        return;
    }
    let dir = temp("cert");
    let config_path = dir.join("config.json");
    // A folder with a space and an accent, as a Windows profile has.
    let source = dir.join("Área de Trabalho ç");
    std::fs::create_dir_all(&source).unwrap();
    let good = certificate::demo_pfx(&source, "s3cret pass").unwrap();
    let file = source.join("meu certificado.pfx");
    std::fs::write(&file, &good).unwrap();
    let name = file.to_string_lossy().to_string();

    // No consent: nothing is imported and nothing is enabled.
    let refused = certificate_set(&config_path, &name, &good, "s3cret pass", false).unwrap_err();
    assert_eq!(refused.code, EXIT_USAGE);
    assert_eq!(refused.json["code"], "CONSENT_REQUIRED");
    assert!(!config_path.exists());
    // Wrong password, and a file that is no certificate: exit 3, nothing kept.
    for (pfx, password, code) in [
        (good.as_slice(), "wrong", "CERTIFICATE_PASSWORD_WRONG"),
        (&b"not a pfx"[..], "s3cret pass", "CERTIFICATE_INVALID"),
    ] {
        let bad = certificate_set(&config_path, &name, pfx, password, true).unwrap_err();
        assert_eq!(
            (bad.code, bad.json["code"].as_str()),
            (EXIT_INVALID, Some(code))
        );
        assert!(!bad.text.contains("s3cret") && !bad.json.to_string().contains("s3cret"));
    }
    assert!(!certificate::imported(&config::certificate_dir_for(
        &config_path
    )));
    assert_eq!(
        std::fs::read_dir(&dir).unwrap().count(),
        1,
        "a trial folder was left"
    );

    let found = certificate_set(&config_path, &name, &good, "s3cret pass", true).unwrap();
    assert!(found.ok && found.has_private_key);
    assert!(found.subject.unwrap().contains("not a real certificate"));
    let text = std::fs::read_to_string(&config_path).unwrap();
    assert!(text.contains("\"certificate_enabled\": true"));
    assert!(text.contains("\"certificate_name\": \"meucertificado.pfx\""));
    // Neither the password nor the folder it came from is in the config.
    assert!(!text.contains("s3cret") && !text.contains("Trabalho"));
    let status = certificate_status(&config_path);
    assert_eq!(
        (status["enabled"].as_bool(), status["imported"].as_bool()),
        (Some(true), Some(true))
    );
    assert!(!status.to_string().contains("s3cret"));
    let loaded = Settings::load_json(&config_path);
    assert!(loaded.certificate_enabled && loaded.config_warning.is_none());
    assert_eq!(
        crate::cli::certificate_check(&loaded).unwrap().code(),
        "CERTIFICATE_OK"
    );
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let kept = certificate::password_path(&loaded.certificate_dir);
        assert_eq!(
            std::fs::metadata(kept).unwrap().permissions().mode() & 0o777,
            0o600
        );
    }
    // The original was read, not changed.
    assert_eq!(std::fs::read(&file).unwrap(), good);

    // Enabled by hand without the consent key: the config is refused.
    let mut by_hand = config::read_json(&config_path).unwrap();
    by_hand.remove("certificate_consent");
    assert!(Settings::from_json_map(&by_hand)
        .unwrap_err()
        .to_string()
        .contains("certificate_consent"));

    certificate_disable(&config_path, false).unwrap();
    assert!(!Settings::load_json(&config_path).certificate_enabled);
    assert!(certificate::imported(&config::certificate_dir_for(
        &config_path
    )));
    certificate_disable(&config_path, true).unwrap();
    assert!(!certificate::imported(&config::certificate_dir_for(
        &config_path
    )));
    assert_eq!(
        certificate::validate_imported(&config::certificate_dir_for(&config_path)).code,
        "CERTIFICATE_MISSING"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn an_expired_certificate_and_one_without_a_key_are_named() {
    if !openssl_here() {
        eprintln!("skipped: no openssl program");
        return;
    }
    let dir = temp("cert-bad");
    let at = |name: &str| dir.join(name).to_string_lossy().to_string();
    let run = |args: &[&str]| certificate::openssl(args, b"").unwrap().0;
    assert!(run(&["genrsa", "-out", &at("k.pem"), "2048"]));
    assert!(run(&[
        "req",
        "-new",
        "-key",
        &at("k.pem"),
        "-subj",
        "/CN=old",
        "-out",
        &at("r.csr")
    ]));
    // Signed to have ended yesterday. An openssl that refuses a negative
    // number of days leaves this case to the ones that do not.
    if !run(&[
        "x509",
        "-req",
        "-in",
        &at("r.csr"),
        "-signkey",
        &at("k.pem"),
        "-days",
        "-1",
        "-out",
        &at("c.pem"),
    ]) {
        eprintln!("skipped: this openssl does not make an expired certificate");
        return;
    }
    assert!(run(&[
        "pkcs12",
        "-export",
        "-inkey",
        &at("k.pem"),
        "-in",
        &at("c.pem"),
        "-out",
        &at("expired.pfx"),
        "-passout",
        "pass:pw"
    ]));
    assert!(run(&[
        "pkcs12",
        "-export",
        "-nokeys",
        "-in",
        &at("c.pem"),
        "-out",
        &at("nokey.pfx"),
        "-passout",
        "pass:pw"
    ]));
    let expired = certificate::validate(&dir.join("expired.pfx"), "pw");
    assert_eq!((expired.ok, expired.code), (false, "CERTIFICATE_EXPIRED"));
    assert!(expired.has_private_key && expired.not_after.is_some());
    let nokey = certificate::validate(&dir.join("nokey.pfx"), "pw");
    assert_eq!(
        (nokey.ok, nokey.code),
        (false, "CERTIFICATE_NO_PRIVATE_KEY")
    );
    assert_eq!(
        certificate::validate(&dir.join("absent.pfx"), "pw").code,
        "CERTIFICATE_MISSING"
    );
    assert!(certificate::check_password("two\nlines").is_err());
    let _ = std::fs::remove_dir_all(&dir);
}
