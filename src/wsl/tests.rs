use super::*;

#[test]
fn the_uninstall_takes_only_the_wslconfig_the_install_wrote() {
    let written = with_reclaim(&merge_wslconfig("", "3276MB", 2));
    let mark = hex(&Sha256::digest(written.as_bytes()));
    assert!(wslconfig_is_ours(written.as_bytes(), &format!("{mark}\n")));
    let edited = format!("{written}[experimental]\nsparseVhd=true\n");
    assert!(!wslconfig_is_ours(edited.as_bytes(), &mark));
    assert!(!wslconfig_is_ours(written.as_bytes(), ""));
}

fn args(list: &[&str]) -> Vec<String> {
    list.iter().map(|s| s.to_string()).collect()
}

#[test]
fn flags_take_values_switches_and_refuse_typos() {
    let flags = parse_flags(
        &args(&["--poll-url", "https://x/poll", "--no-task", "--max-slots=2"]),
        &["--poll-url", "--max-slots"],
        &["--no-task"],
    )
    .unwrap();
    assert_eq!(flags.get("--poll-url"), Some("https://x/poll"));
    assert_eq!(flags.get("--max-slots"), Some("2"));
    assert!(flags.has("--no-task"));
    assert!(!flags.has("--purge"));
    assert_eq!(parse_count(&flags, "--max-slots", 1, 1..=256).unwrap(), 2);
    assert_eq!(parse_count(&flags, "--missing", 7, 1..=256).unwrap(), 7);

    assert!(parse_flags(&args(&["--pol-url", "x"]), &["--poll-url"], &[]).is_err());
    assert!(parse_flags(&args(&["--poll-url"]), &["--poll-url"], &[]).is_err());
    assert!(parse_flags(&args(&["--poll-url="]), &["--poll-url"], &[]).is_err());
    assert!(parse_flags(&args(&["--no-task=1"]), &[], &["--no-task"]).is_err());
    assert!(parse_flags(&args(&["extra"]), &[], &[]).is_err());
    let flags = parse_flags(&args(&["--max-slots", "0"]), &["--max-slots"], &[]).unwrap();
    assert!(parse_count(&flags, "--max-slots", 1, 1..=256).is_err());
    let flags = parse_flags(&args(&["--max-slots", "x"]), &["--max-slots"], &[]).unwrap();
    assert!(parse_count(&flags, "--max-slots", 1, 1..=256).is_err());
}

#[test]
fn wsl_list_output_is_utf16_and_parses() {
    let text = "  NAME              STATE           VERSION\r\n* Ubuntu            Running         2\r\n  shutup-and-run    Stopped         2\r\n  docker-desktop    Stopped         1\r\n";
    let mut bytes = vec![0xff, 0xfe];
    for unit in text.encode_utf16() {
        bytes.extend_from_slice(&unit.to_le_bytes());
    }
    let decoded = decode_console(&bytes);
    assert!(decoded.starts_with("  NAME"));
    assert!(!decoded.contains('\r'));
    let distros = parse_distros(&decoded);
    assert_eq!(distros.len(), 3);
    assert_eq!(
        distros[0],
        Distro {
            name: "Ubuntu".into(),
            state: "Running".into(),
            version: "2".into(),
            default: true
        }
    );
    assert_eq!(distros[1].name, DISTRO);
    assert_eq!(distros[1].version, "2");
    assert!(!distros[1].default);
    assert_eq!(distros[2].version, "1");

    // A Portuguese Windows localizes the header and the state.
    let pt = "  NOME              ESTADO           VERSÃO\n* Ubuntu            Em Execução      2\n  shutup-and-run    Parado           2\nO Subsistema do Windows para Linux não tem distribuições instaladas.\n";
    let distros = parse_distros(pt);
    assert_eq!(distros.len(), 2);
    assert_eq!(distros[0].state, "Em Execução");
    assert_eq!(distros[1].name, DISTRO);
    assert_eq!(distros[1].version, "2");

    // UTF-8 from a Linux process is left as it is, minus CRLF.
    assert_eq!(decode_console(b"28.0.1\r\n"), "28.0.1\n");
    assert_eq!(decode_console(b""), "");
    assert!(parse_distros("").is_empty());
    assert!(parse_distros("  NAME  STATE  VERSION\n").is_empty());
}

#[test]
fn exec_args_run_the_program_directly_as_root() {
    assert_eq!(
        wsl_exec_args(&["docker", "info"]),
        vec!["-d", "shutup-and-run", "-u", "root", "-e", "docker", "info"]
    );
}

#[test]
fn the_install_config_is_one_the_service_accepts() {
    let options = InstallOptions {
        poll_url: Some("https://orchestrator.example/poll?user=ana".into()),
        poll_interval_secs: Some(40),
        max_slots: Some(2),
        worker_name: None,
        poll_token: Some("b".repeat(32)),
        language: None,
    };
    let map = install_config(None, &options, "DESK-07", "hello-world");
    let settings = crate::config::Settings::from_json_map(&map).unwrap();
    assert!(settings.http_plain);
    assert_eq!(settings.listen.to_string(), INNER_LISTEN);
    assert_eq!(settings.max_slots, 2);
    assert!(settings.poll_any_image);
    assert_eq!(
        settings.poll_url.as_deref(),
        Some("https://orchestrator.example/poll?user=ana")
    );
    assert_eq!(settings.poll_interval, Duration::from_secs(40));
    assert_eq!(settings.worker_name, "DESK-07");
    assert_eq!(settings.worker_os, "windows");
    assert!(settings.poll_token.is_some());
    assert!(settings.status_page);

    // No poll URL: idle, and the smoke image is the one allowed image.
    let idle = install_config(None, &InstallOptions::default(), "DESK-07", "hello-world");
    let settings = crate::config::Settings::from_json_map(&idle).unwrap();
    assert!(settings.poll_url.is_none() && !settings.poll_any_image);
    assert_eq!(settings.allowlist, vec!["hello-world".to_string()]);
    assert!(settings.listen.ip().is_loopback());
}

#[test]
fn a_reinstall_keeps_the_config_and_changes_only_what_was_asked() {
    let first = install_config(
        None,
        &InstallOptions {
            poll_url: Some("https://jobs.example/poll?user=ana".into()),
            max_slots: Some(3),
            poll_token: Some("b".repeat(32)),
            ..InstallOptions::default()
        },
        "DESK-07",
        "hello-world",
    );
    // The person changed two things on the page since.
    let mut edited = first.clone();
    edited.insert("poll_any_image".into(), serde_json::json!(false));
    edited.insert("admin_password".into(), serde_json::json!("changed"));

    let again = install_config(
        Some(&edited),
        &InstallOptions::default(),
        "OTHER",
        "hello-world",
    );
    assert_eq!(again, edited, "an install with no options changes nothing");

    let moved = install_config(
        Some(&edited),
        &InstallOptions {
            poll_url: Some("https://jobs.example/poll?user=bia".into()),
            ..InstallOptions::default()
        },
        "OTHER",
        "hello-world",
    );
    assert_eq!(moved["poll_url"], "https://jobs.example/poll?user=bia");
    assert_eq!(moved["poll_any_image"], false);
    assert_eq!(moved["max_slots"], 3);
    assert_eq!(moved["token"], first["token"]);
    assert_eq!(moved["poll_token"], first["poll_token"]);
    assert_eq!(moved["worker_name"], "DESK-07");

    // What 0.2.4 wrote, carried over with the token from its env file.
    let old = "listen = \"127.0.0.1:8787\"\nhttp = true\nmax_slots = 2\nallowlist = []\n\
                   poll_url = \"https://jobs.example/poll\"\npoll_interval_secs = 15\n\
                   poll_any_image = true\nworker_name = \"DESK-07\"\nworker_os = \"windows\"\n\
                   status_page = true\nhistory_path = \"/var/lib/shutup-and-run/jobs.sqlite\"\n";
    let carried = config_from_toml(old, Some("c".repeat(32))).unwrap();
    let map = install_config(
        Some(&carried),
        &InstallOptions::default(),
        "X",
        "hello-world",
    );
    let settings = crate::config::Settings::from_json_map(&map).unwrap();
    assert_eq!(
        settings.poll_url.as_deref(),
        Some("https://jobs.example/poll")
    );
    assert_eq!(settings.max_slots, 2);
    assert_eq!(
        settings.poll_token.as_ref().unwrap().as_str(),
        "c".repeat(32)
    );
    assert!(config_from_toml("not = [toml", None).is_none());

    // Migration of an old config whose interval is under the minimum (the
    // 15 above): as it was left on the disk it still loads, polls every
    // 30 s and says so; the install then writes 30 and the warning ends.
    let mut left = carried.clone();
    left.insert("token".into(), map["token"].clone());
    left.insert("allowlist".into(), map["allowlist"].clone());
    let as_left = crate::config::Settings::from_json_map(&left).unwrap();
    assert_eq!(as_left.poll_interval, Duration::from_secs(30));
    assert_eq!(as_left.poll_interval_raised_from, Some(15));
    let note = crate::cli::poll_interval_note(&as_left).unwrap();
    assert!(note.contains("15") && note.contains("polls every 30 s"));
    assert_eq!(map["poll_interval_secs"], 30);
    assert_eq!(settings.poll_interval, Duration::from_secs(30));
    assert_eq!(settings.poll_interval_raised_from, None);
    assert!(crate::cli::poll_interval_note(&settings).is_none());

    // `wsl install --poll-interval-secs 5` is an invalid value (exit 3),
    // like `config set poll_interval_secs 5`.
    assert_eq!(install_interval(None), Ok(None));
    assert_eq!(install_interval(Some("30")), Ok(Some(30)));
    assert_eq!(install_interval(Some("3600")), Ok(Some(3600)));
    for bad in ["5", "29", "0", "3601", "soon", ""] {
        let said = install_interval(Some(bad)).unwrap_err();
        assert!(said.contains("at least 30"), "{bad}: {said}");
    }

    // `--language pt` is the config key `language`.
    let portuguese = install_config(
        None,
        &InstallOptions {
            language: Some("pt".into()),
            ..InstallOptions::default()
        },
        "X",
        "hello-world",
    );
    assert_eq!(
        crate::config::Settings::from_json_map(&portuguese)
            .unwrap()
            .language,
        "pt"
    );

    // A pairing query in the poll URL goes into the config whole.
    let paired = install_config(
        None,
        &InstallOptions {
            poll_url: Some(
                "https://jobs.example/poll?cpf=00000000000&email=nobody%40example.com".into(),
            ),
            ..InstallOptions::default()
        },
        "X",
        "hello-world",
    );
    assert_eq!(
        crate::config::Settings::from_json_map(&paired)
            .unwrap()
            .poll_url
            .as_deref(),
        Some("https://jobs.example/poll?cpf=00000000000&email=nobody%40example.com")
    );
    assert_eq!(
        crate::config::masked(&paired)["poll_url"],
        "https://jobs.example/poll?cpf=***&email=***"
    );

    assert_eq!(
        shortcut_text("127.0.0.1:8788"),
        "[InternetShortcut]\r\nURL=http://127.0.0.1:8788/\r\n"
    );
    assert!(shortcut_text("0.0.0.0:8787").contains("http://127.0.0.1:8787/"));
}

#[test]
fn env_wsl_conf_and_serve_script_have_the_expected_shape() {
    let conf = render_wsl_conf();
    assert!(conf.contains("[automount]\nenabled = false"));
    assert!(conf.contains("[interop]\nenabled = false"));
    assert!(conf.contains("[boot]\nsystemd = true"));
    assert!(!conf.contains("service docker"));
    assert!(DOCKER_STEPS
        .iter()
        .any(|(_, s)| s.contains("systemctl enable --now docker")));
    assert!(JOURNAL_CAP_SCRIPT.contains("/etc/systemd/journald.conf.d/shutup-and-run.conf"));
    assert!(JOURNAL_CAP_SCRIPT.contains("'[Journal]\\nSystemMaxUse=100M\\n"));
    let script = render_serve_script();
    assert!(script.contains("systemctl start docker"));
    assert!(script.starts_with("#!/bin/sh\n"));
    assert!(!script.contains("/etc/shutup-and-run/env"));
    assert!(script.ends_with("exec /usr/local/bin/shutup-and-run serve\n"));
    assert_eq!(validate_wsl_memory("4GB").unwrap(), "4GB");
    assert_eq!(validate_wsl_memory("512MB").unwrap(), "512MB");
    assert!(validate_wsl_memory("lots").is_err());
    assert!(validate_wsl_memory("").is_err());
}

const GIB: u64 = crate::resources::GIB;

#[test]
fn the_wsl2_budget_is_about_40_percent_of_the_ram_and_half_the_processors() {
    assert_eq!(wsl_budget(16 * GIB, 8), (6553, 4));
    assert_eq!(wsl_budget(8 * GIB, 4), (3276, 2));
    assert_eq!(wsl_budget(32 * GIB, 16), (13107, 8));
    // Too small for 40% to hold Docker and a job: 2 GiB, or half the RAM.
    assert_eq!(wsl_budget(4 * GIB, 2), (2048, 1));
    assert_eq!(wsl_budget(3 * GIB, 1), (1536, 1));
    // What the service then gives one job inside such a VM.
    let job = |ram| crate::resources::shared_pc_memory(Some(wsl_budget(ram, 4).0 * 1024 * 1024));
    assert_eq!(job(16 * GIB), 3 * GIB / 2);
    // An 8 GiB PC's VM (3276 MB) holds the full 1.5 GiB.
    assert_eq!(job(8 * GIB), 3 * GIB / 2);
    assert_eq!(job(4 * GIB), GIB);
}

#[test]
fn the_doctor_names_the_programs_only_while_the_pc_is_short() {
    let list = || vec![("chrome.exe".to_string(), 3 * GIB)];
    let pc = serde_json::json!({"short_of": "pc", "to_free_bytes": 1});
    let check = programs_check(Some(&pc), list).unwrap();
    assert_eq!(check.code(), crate::memory::PROGRAMS_CODE);
    assert_eq!(check.detail, "using the most memory: chrome 3.0 GiB");
    let vm = serde_json::json!({"short_of": "wsl2"});
    assert!(programs_check(Some(&vm), list).is_none());
    assert!(programs_check(None, list).is_none());
    assert!(programs_check(Some(&pc), Vec::new).is_none());
}

#[test]
fn a_wsl2_disk_much_bigger_than_its_use_is_worth_compacting() {
    let big = vhd_check(24 * GIB, Some(6 * GIB), false);
    assert_eq!(big.code(), "WSL_DISK_TO_COMPACT");
    assert_eq!(
            big.detail,
            "the WSL2 disk is 24.0 GiB on Windows, 6.0 GiB of it in use: 18.0 GiB could go back to Windows"
        );
    assert!(big.hint().contains("docs/WINDOWS.md"));
    // Under 5 GiB of slack, or under twice the use: nothing to do.
    assert!(vhd_check(7 * GIB, Some(3 * GIB), false).ok);
    assert!(vhd_check(30 * GIB, Some(20 * GIB), false).ok);
    // Sparse gives it back by itself; an unknown use says only the size.
    assert!(vhd_check(24 * GIB, Some(6 * GIB), true).ok);
    assert!(vhd_check(24 * GIB, None, false).ok);
}

#[test]
fn auto_memory_reclaim_is_added_once_and_an_owners_value_is_kept() {
    let theirs = "[wsl2]\r\nmemory=4GB\r\n[experimental]\r\nsparseVhd=true\r\n";
    let added = with_reclaim(theirs);
    assert_eq!(
            added,
            "[wsl2]\r\nmemory=4GB\r\n[experimental]\r\nautoMemoryReclaim=dropcache\r\nsparseVhd=true\r\n"
        );
    assert_eq!(with_reclaim(&added), added);
    assert_eq!(wslconfig_reclaim(&added).as_deref(), Some("dropcache"));
    assert_eq!(
        with_reclaim("[wsl2]\nmemory=4GB\n"),
        "[wsl2]\nmemory=4GB\n[experimental]\nautoMemoryReclaim=dropcache\n"
    );
    let off = "[experimental]\nAutoMemoryReclaim = disabled\n";
    assert_eq!(with_reclaim(off), off);
    assert_eq!(wslconfig_reclaim("# autoMemoryReclaim=gradual\n"), None);

    // Inside the budget but keeping its cache: a warning of its own.
    let limits = wsl_limits(
        Some(16 * GIB),
        8,
        Some("[wsl2]\nmemory=4GB\nprocessors=2\n"),
        (None, None),
    );
    assert!(limits.within());
    assert_eq!(limits.reclaim, None);
    let check = wsl_limits_check(&limits, None);
    assert_eq!(check.code(), "WSL_MEMORY_NOT_RECLAIMED");
    assert!(check.hint().contains("wsl limits --apply"));
    let limits = wsl_limits(
        Some(16 * GIB),
        8,
        Some("[wsl2]\nmemory=4GB\nprocessors=2\n[experimental]\nautoMemoryReclaim=dropcache\n"),
        (None, None),
    );
    assert!(wsl_limits_check(&limits, None).ok);

    // No .wslconfig at all: the budget line also names the reclaim `--apply` adds.
    let none = wsl_limits(Some(16 * GIB), 8, None, (None, None));
    let check = wsl_limits_check(&none, None);
    assert_eq!(check.code(), "WSL_LIMITS_ABOVE_BUDGET");
    assert!(check.detail.contains("no autoMemoryReclaim either"));
}

#[test]
fn an_existing_wslconfig_keeps_everything_that_is_not_ours() {
    let theirs = "# my settings\r\n[wsl2]\r\nswap=0\r\nMemory = 12GB\r\n# processors=99\r\n\r\n[experimental]\r\nsparseVhd=true\r\nmemory=1GB\r\n";
    assert_eq!(wslconfig_values(theirs), (Some("12GB".to_string()), None));
    let merged = merge_wslconfig(theirs, "6553MB", 4);
    assert_eq!(
            merged,
            "# my settings\r\n[wsl2]\r\nprocessors=4\r\nswap=0\r\nmemory=6553MB\r\n# processors=99\r\n\r\n[experimental]\r\nsparseVhd=true\r\nmemory=1GB\r\n"
        );
    // Merging again changes nothing.
    assert_eq!(merge_wslconfig(&merged, "6553MB", 4), merged);
    assert_eq!(
        wslconfig_values(&merged),
        (Some("6553MB".to_string()), Some("4".to_string()))
    );

    // No [wsl2] section: it is added after what is there.
    assert_eq!(
        merge_wslconfig("[experimental]\nsparseVhd=true\n", "4GB", 2),
        "[experimental]\nsparseVhd=true\n[wsl2]\nmemory=4GB\nprocessors=2\n"
    );
    // No file.
    assert_eq!(
        merge_wslconfig("", "3276MB", 2),
        "[wsl2]\nmemory=3276MB\nprocessors=2\n"
    );
}

#[test]
fn wsl_limits_report_a_file_that_lets_wsl2_take_more() {
    let none = (None, None);
    // No file: both limits are missing.
    let limits = wsl_limits(Some(16 * GIB), 8, None, none);
    assert_eq!(limits.budget, (6553, 4));
    assert_eq!(limits.problems.len(), 2);
    let check = wsl_limits_check(&limits, None);
    assert!(!check.ok && check.soft);
    assert!(check.hint().contains("shutup-and-run wsl limits --apply"));
    assert!(check.hint().contains("wsl --shutdown"));

    // A file above the budget, and one the owner set lower.
    let limits = wsl_limits(
        Some(16 * GIB),
        8,
        Some("[wsl2]\nmemory=12GB\nprocessors=8\n"),
        none,
    );
    assert_eq!(
        limits.problems,
        vec![
            "memory=12GB is above the budget of 6553MB",
            "processors=8 is above the budget of 4"
        ]
    );
    let lower = wsl_limits(
        Some(16 * GIB),
        8,
        Some("[wsl2]\nmemory=4GB\nprocessors=2\n[experimental]\nautoMemoryReclaim=dropcache\n"),
        none,
    );
    assert!(lower.within());
    assert!(wsl_limits_check(&lower, Some((4 * GIB, 2))).ok);
    let junk = wsl_limits(
        Some(16 * GIB),
        8,
        Some("[wsl2]\nmemory=lots\nprocessors=x\n"),
        none,
    );
    assert_eq!(junk.problems.len(), 2);

    // The file is right but the VM booted before it was written.
    let stale = wsl_limits_check(&lower, Some((8 * GIB, 8)));
    assert!(!stale.ok && stale.soft);
    assert!(stale.detail.contains("not in effect yet"));
    assert!(!stale.hint().contains("--apply"));

    // What the operator asked for replaces the worked-out budget.
    let asked = wsl_limits(
        Some(16 * GIB),
        8,
        Some("[wsl2]\nmemory=8GB\nprocessors=6\n"),
        (Some(8192), Some(6)),
    );
    assert!(asked.within());
    // A PC whose RAM cannot be read is treated as 8 GiB.
    assert_eq!(wsl_limits(None, 4, None, none).budget, (3276, 2));
}

#[test]
fn the_desktop_path_survives_accents_and_the_install_survives_a_silent_poll_url() {
    use base64::Engine;
    let b64 = |s: &str| base64::engine::general_purpose::STANDARD.encode(s);
    // What PowerShell prints for a Portuguese OneDrive desktop.
    let desktop = "C:\\Users\\José\\OneDrive\\Área de Trabalho";
    let printed = format!("{}\r\n", b64(desktop));
    let path = path_from_base64(&printed).unwrap();
    assert_eq!(path, PathBuf::from(desktop));
    assert!(path
        .join(SHORTCUT_FILE)
        .to_string_lossy()
        .contains("Área de Trabalho"));
    assert_eq!(
        path_from_base64(&b64("C:\\Users\\Ana\\Desktop")).unwrap(),
        PathBuf::from("C:\\Users\\Ana\\Desktop")
    );
    for bad in ["", "\r\n", "not base64 !!", &b64("   ")] {
        assert!(path_from_base64(bad).is_none(), "{bad:?}");
    }

    // An upgrade whose poll URL does not answer this minute is complete.
    let up = check("service", true, "running (idle)");
    let silent = check(
        "poll",
        false,
        "cannot reach https://q.example/poll: no answer in 8 s",
    )
    .coded("POLL_UNREACHABLE");
    assert!(install_healthy(&[
        up.clone(),
        silent.clone(),
        soft("task", false, "")
    ]));
    assert!(service_answers(&[up.clone(), silent]));
    // Anything else that failed still fails it.
    assert!(!install_healthy(&[up, check("docker", false, "down")]));

    // A kept config with the old 2 s interval is raised by the install.
    let mut old = JsonMap::new();
    old.insert("poll_interval_secs".into(), serde_json::json!(2));
    let options = InstallOptions {
        poll_url: None,
        max_slots: None,
        poll_interval_secs: None,
        worker_name: None,
        poll_token: None,
        language: None,
    };
    let map = install_config(Some(&old), &options, "PC", "hello-world");
    assert_eq!(map["poll_interval_secs"], 30);
    assert_eq!(
        install_config(None, &options, "PC", "hello-world").get("poll_interval_secs"),
        None
    );
}

#[test]
fn the_report_takes_the_last_problems_of_the_log() {
    let log = "a INFO up\nb WARN poll: refused\nc INFO ok\nd ERROR docker\ne the service failed\n";
    assert_eq!(
        problems_in(log, 400, 2),
        vec!["d ERROR docker", "e the service failed"]
    );
    assert!(problems_in("INFO fine\n", 400, 12).is_empty());
    assert_eq!(
        problems_in(&format!("WARN {}", "x".repeat(900)), 5, 5)[0].len(),
        300
    );
}

#[test]
fn sha256_lines_match_by_base_name() {
    let sums = "0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef  dist/shutup-and-run-x86_64-unknown-linux-musl\n\
                    fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210 *ubuntu-noble-wsl-amd64-24.04lts.rootfs.tar.gz\n\
                    nothash  other\n";
    assert_eq!(
        sha256_for(sums, MUSL_ASSET).as_deref(),
        Some("0123456789abcdef0123456789abcdef0123456789abcdef0123456789abcdef")
    );
    assert_eq!(
        sha256_for(sums, ROOTFS_FILE).as_deref(),
        Some("fedcba9876543210fedcba9876543210fedcba9876543210fedcba9876543210")
    );
    assert_eq!(sha256_for(sums, "other"), None);
    assert_eq!(sha256_for(sums, "missing"), None);
    assert_eq!(
        sums_url_for("https://x.example/a/b/file.tar.gz"),
        "https://x.example/a/b/SHA256SUMS"
    );
    assert!(
        release_url(MUSL_ASSET).ends_with(&format!("/v{}/{MUSL_ASSET}", env!("CARGO_PKG_VERSION")))
    );

    let dir = std::env::temp_dir().join(format!("shutup-and-run-sha-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let file = dir.join("x");
    std::fs::write(&file, b"abc").unwrap();
    assert_eq!(
        sha256_file(&file).unwrap(),
        "ba7816bf8f01cfea414140de5dae2223b00361a396177a9cb410ff61f20015ad"
    );
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn task_command_line_and_report() {
    assert!(is_token(&"a".repeat(64)));
    assert!(!is_token("short"));
    assert!(!is_token("has space in it, and is long enough"));

    let script = task_register_script(Path::new(r"C:\ProgramData\shutup-and-run\it's.exe"));
    // No window: the console host is headless and the .exe is its argument.
    assert!(script.contains(r"-Execute ($env:WINDIR + '\System32\conhost.exe')"));
    assert!(script.contains(
            r"-Argument ('--headless ' + $q + 'C:\ProgramData\shutup-and-run\it''s.exe' + $q + ' wsl serve --background')"
        ));
    assert!(script.contains("$q = [char]34"));
    assert!(graceful_stop_script(3).contains("docker stop -t 3 $ids"));
    // The answer to a shutdown comes from the last status line.
    assert!(jobs_running_in(r#"{"slots_used":1,"job_ids":["a"]}"#));
    assert!(jobs_running_in(r#"{"slots_used":null,"job_ids":["a"]}"#));
    assert!(!jobs_running_in(r#"{"slots_used":0,"job_ids":[]}"#));
    assert!(!jobs_running_in("not json"));
    assert!(block_reason().chars().count() < 256);
    assert!(graceful_stop_script(10).starts_with("pkill -TERM -x shutup-and-run;"));
    // Tied to the current user, which is what a non-administrator may register.
    assert!(script.contains(r"$u = $env:USERDOMAIN + '\' + $env:USERNAME"));
    assert!(script.contains("New-ScheduledTaskTrigger -AtLogOn -User $u"));
    assert!(script.contains("-TaskName 'shutup-and-run'"));
    assert!(script.contains("-RunLevel Limited -Force"));
    assert!(script.contains("-AllowStartIfOnBatteries"));
    assert!(script.contains("-DontStopIfGoingOnBatteries"));
    assert!(script.contains("[TimeSpan]::Zero"));
    assert!(script.contains("IgnoreNew"));
    assert!(script.contains("-RestartCount 999 -RestartInterval (New-TimeSpan -Minutes 1)"));
    assert!(!script.contains('"'));
    assert!(!script.contains("ONLOGON"));

    // A machine that only lends: at boot, as SYSTEM, same action and settings.
    let boot = boot_task_script(
        Path::new(r"C:\ProgramData\shutup-and-run\shutup-and-run.exe"),
        "shutup-and-run-internet",
        "internet serve --background",
    );
    assert!(boot.contains("New-ScheduledTaskTrigger -AtStartup;"));
    assert!(boot.contains("-UserId 'SYSTEM' -LogonType ServiceAccount"));
    assert!(boot.contains("-Settings $s -Principal $p -Force"));
    assert!(!boot.contains("-AtLogOn") && !boot.contains("-RunLevel Limited"));
    assert!(boot.contains("--headless "));
    assert!(boot.contains("-RestartCount 999"));
    assert!(!boot.contains('"'));

    let checks = vec![
        check("wsl", true, "ok"),
        check("docker", false, "no"),
        soft("task", false, "absent"),
    ];
    let (text, healthy) = report(&checks);
    assert!(!healthy);
    assert!(text.contains("FAIL docker"));
    assert!(text.contains("--   task"));
    let (_, healthy) = report(&[check("wsl", true, ""), soft("task", false, "")]);
    assert!(healthy);

    assert_eq!(tail("a\nb\nc\n", 2), vec!["b", "c"]);
    assert_eq!(tail("a\n", 5), vec!["a"]);
    assert!(tail("", 5).is_empty());
}

#[test]
fn output_lines_and_console_absence() {
    let out = Output {
        status: Some(1),
        stdout: b"\n  first\nsecond\n".to_vec(),
        stderr: b"oops\n".to_vec(),
    };
    assert_eq!(out.one_line(), "exit 1: first");
    // A failed step shows how it ended and the end of its output.
    let failed = step_failed("apt-get update", "apt-get update -q", &out);
    assert!(failed
        .to_string()
        .starts_with("apt-get update failed\n  command: apt-get update -q\n  exit 1\n"));
    assert!(failed.to_string().ends_with("    second\n    oops"));
    let long = Output {
        status: Some(2),
        stdout: (1..=50)
            .map(|i| format!("line {i}\n"))
            .collect::<String>()
            .into_bytes(),
        stderr: b"the real reason\n".to_vec(),
    };
    let tail = long.tail(FAIL_LINES);
    assert_eq!(tail.lines().count(), FAIL_LINES + 1);
    assert!(!tail.contains("line 31\n"));
    assert!(tail.contains("line 32\n"));
    assert!(tail.ends_with("the real reason"));
    assert!(out.text().contains("oops"));
    let out = Output {
        status: None,
        stdout: Vec::new(),
        stderr: Vec::new(),
    };
    assert_eq!(out.one_line(), "timed out: ");

    // On a machine without wsl.exe the doctor says so in its first line
    // and exits 1. On Windows with WSL this test still passes when the
    // distribution is absent, because the second check fails instead.
    if cfg!(not(windows)) {
        let (checks, _) = doctor(DEFAULT_SMOKE_IMAGE, 1).unwrap();
        assert_eq!(checks.len(), 1);
        assert!(!checks[0].ok);
        assert!(checks[0].detail.contains("wsl.exe"), "{}", checks[0].detail);
        let (_, healthy) = report(&checks);
        assert!(!healthy);
    }
}

#[test]
fn a_reinstall_waits_for_the_supervisor_lock_and_knows_what_the_service_said() {
    let dir = std::env::temp_dir().join(format!("sar-wsl-lock-{}", std::process::id()));
    std::fs::create_dir_all(&dir).unwrap();
    let path = dir.join(SUPERVISOR_LOCK);

    // A supervisor that ends while the install waits: the lock is taken,
    // and while the install holds it no supervisor can start.
    let held = crate::lock::acquire(&path).unwrap();
    let release = std::thread::spawn(move || {
        std::thread::sleep(Duration::from_millis(150));
        drop(held);
    });
    let mut stuck = 0;
    let ours = wait_for_lock(&path, 40, Duration::from_millis(25), || stuck += 1).unwrap();
    release.join().unwrap();
    assert!(crate::lock::acquire(&path).is_err());
    drop(ours);

    // One that never ends: `on_stuck` runs once, then the install stops
    // with an error instead of writing a config nothing will read.
    let held = crate::lock::acquire(&path).unwrap();
    let mut stuck = 0;
    let refused = wait_for_lock(&path, 6, Duration::from_millis(5), || stuck += 1);
    assert!(refused.unwrap_err().contains("already running"));
    assert_eq!(stuck, 1);
    drop(held);
    let _ = std::fs::remove_dir_all(&dir);

    // Never this process, which is also named shutup-and-run.exe, and
    // only the supervisors: not the monitor or internet sharing.
    let script = end_processes_script(SUPERVISOR_PROCESS, true, 4242);
    assert!(script.contains("$_.ProcessId -ne 4242"), "{script}");
    assert!(script.contains(r"-match '\swsl\s+serve'"), "{script}");
    assert!(
        script.contains("($true -and -not $_.CommandLine)"),
        "{script}"
    );
    assert!(!script.contains('"'), "one argument: {script}");
    let mine = end_processes_script(crate::monitor::PROCESS, false, 1);
    assert!(mine.contains("($false -and"), "{mine}");

    // The install insists on a service the doctor saw running.
    let up = check("service", true, "running (idle)");
    let down = check("service", false, "not running");
    assert!(down.hint().contains("`shutup-and-run wsl start`"));
    assert!(!service_answers(&[check("wsl", true, ""), down]));
    assert!(service_answers(&[check("wsl", true, ""), up]));
}

/// The first defect: the old service kept running, on the old config,
/// after the install wrote a new one. The stop script returns only when
/// no process of that name is left.
#[test]
fn the_first_host_feed_line_already_has_the_cpu_use() {
    // (idle, total) as GetSystemTimes counts them.
    let mut readings = vec![Some((0, 0)), Some((50, 100)), Some((80, 200)), None].into_iter();
    let mut slept = Vec::new();
    let mut sent = Vec::new();
    feed_cpu(
        || readings.next().flatten(),
        |d| slept.push(d),
        |busy| {
            sent.push(busy);
            sent.len() < 3
        },
    );
    // 50 of 100 idle, then 30 of 100: the first line is not empty.
    assert_eq!(sent, vec![Some(50), Some(70), None]);
    assert_eq!(slept[0], CPU_FIRST_SAMPLE);
    assert!(slept[1..].iter().all(|d| *d == crate::host::FEED_EVERY));
    assert!(CPU_FIRST_SAMPLE < crate::host::FEED_EVERY);
}

#[test]
fn the_exe_and_the_binary_in_the_distribution_must_be_one_release() {
    let same = version_check("0.2.15", Some("0.2.15"));
    assert!(same.ok);
    assert!(same.code.is_empty());
    let old = version_check("0.2.15", Some("0.2.11"));
    assert!(!old.ok && !old.soft);
    assert_eq!(old.code, "VERSION_MISMATCH");
    assert!(old.detail.contains("0.2.11") && old.detail.contains("0.2.15"));
    let silent = version_check("0.2.15", None);
    assert_eq!(silent.code, "VERSION_MISMATCH");
    // The doctor's line points at the command that aligns them.
    assert!(crate::hints::hint("VERSION_MISMATCH").contains("wsl update"));

    assert_eq!(
        version_in_location("https://github.com/nailtongomes/shutup-and-run/releases/tag/v0.2.25")
            .as_deref(),
        Some("0.2.25")
    );
    assert_eq!(version_in_location("https://github.com/x/y/releases"), None);
    assert_eq!(version_in_location("/releases/tag/v1.2"), None);
    let behind = update_check("0.2.9", Some("0.2.10")).unwrap();
    assert_eq!(
        (behind.ok, behind.code.as_str()),
        (false, "UPDATE_AVAILABLE")
    );
    assert!(behind.detail.contains("0.2.10 is out"));
    assert!(crate::hints::hint("UPDATE_AVAILABLE").contains("install.ps1"));
    assert!(update_check("0.2.10", Some("0.2.10")).unwrap().ok);
    // A build newer than the release (a branch, a test) is not behind.
    assert!(update_check("0.3.0", Some("0.2.10")).unwrap().ok);
    assert!(update_check("0.2.10", None).is_none());
    assert!(usage().contains("wsl update"));
}

#[test]
fn the_stop_script_returns_only_when_the_old_service_is_gone() {
    let script = stop_service_script(SERVICE_PROCESS);
    assert!(script.starts_with("pkill -TERM -x shutup-and-run;"));
    assert!(script.contains("while pgrep -x shutup-and-run >/dev/null"));
    assert!(script.contains("exit 1"));
    assert!(!script.contains('"'));

    let have = |program: &str| run(program, &["-V"], None, SHORT).is_ok_and(|o| o.ok());
    if !cfg!(target_os = "linux") || !have("pgrep") || !have("pkill") {
        return;
    }
    // A stand-in for the old service: a script under a name of its own,
    // short enough for the 15 characters `pgrep -x` compares. The kernel
    // names the process after the script. Not a copy of `sleep`: where
    // coreutils is one multi-call binary, a copy under another name
    // refuses to run.
    let name = format!("sar-old-{}", std::process::id() % 100_000);
    let dir = std::env::temp_dir().join(format!("{name}-dir"));
    std::fs::create_dir_all(&dir).unwrap();
    let fake = dir.join(&name);
    std::fs::write(&fake, "#!/bin/sh\nwhile :; do sleep 1; done\n").unwrap();
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        std::fs::set_permissions(&fake, std::fs::Permissions::from_mode(0o755)).unwrap();
    }
    let mut old = Command::new(&fake).spawn().unwrap();
    let pid = old.id().to_string();
    // Reaped as it dies, as init does in the distribution. Unreaped, it
    // would stay in the process table and the script would wait for it.
    let reaper = std::thread::spawn(move || old.wait());
    let seen = run("pgrep", &["-x", &name], None, SHORT).unwrap();
    assert!(seen.ok(), "the stand-in is not running");

    let out = run("sh", &["-c", &stop_service_script(&name)], None, SHORT).unwrap();
    assert!(out.ok(), "{}", out.tail(5));
    let after = run("pgrep", &["-x", &name], None, SHORT).unwrap();
    assert_eq!(after.status, Some(1), "the old process survived");
    // Nothing to stop is not an error: a first install has no service.
    let out = run("sh", &["-c", &stop_service_script(&name)], None, SHORT).unwrap();
    assert!(out.ok());
    let _ = reaper.join();
    assert!(!Path::new("/proc").join(pid).exists());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn run_reports_a_timeout_and_a_missing_program() {
    let missing = run("definitely-not-a-program-xyz", &[], None, SHORT).unwrap_err();
    assert!(missing.to_string().contains("not found"));
    if cfg!(unix) {
        let out = run("sh", &["-c", "sleep 5"], None, Duration::from_millis(200)).unwrap();
        assert_eq!(out.status, None);
        let out = run("sh", &["-c", "cat"], Some(b"piped".to_vec()), SHORT).unwrap();
        assert!(out.ok());
        assert_eq!(out.text(), "piped");
    }
}

#[test]
fn cpu_use_is_the_share_of_time_not_idle_between_two_readings() {
    // (idle, total) in any unit. 1000 passed, 250 of them idle.
    assert_eq!(busy_percent((100, 1_000), (350, 2_000)), Some(75));
    assert_eq!(busy_percent((0, 0), (1_000, 1_000)), Some(0));
    assert_eq!(busy_percent((0, 0), (0, 1_000)), Some(100));
    // No time passed, a counter that went back, or idle above total.
    assert_eq!(busy_percent((5, 10), (5, 10)), None);
    assert_eq!(busy_percent((5, 10), (4, 9)), None);
    assert_eq!(busy_percent((0, 0), (2_000, 1_000)), Some(0));
    let feed = host_feed(Some(42));
    assert_eq!(feed.cpu_busy_percent, Some(42));
    assert!(feed.cpus.is_some());
}

#[test]
fn the_battery_and_full_screen_states_are_read_as_windows_documents_them() {
    assert_eq!(power_of(0, 1, 72), (Some(true), Some(72)));
    assert_eq!(power_of(1, 8, 100), (Some(false), Some(100)));
    // A desktop: on the mains, no system battery.
    assert_eq!(power_of(1, 128, 255), (Some(false), None));
    assert_eq!(power_of(255, 255, 255), (None, None));
    // São Paulo, no daylight saving: bias 180.
    assert_eq!(utc_offset_of(0, 180, 0, 0), Some(-3 * 3600));
    // Lisbon in summer: bias 0, daylight bias -60.
    assert_eq!(utc_offset_of(2, 0, 0, -60), Some(3600));
    assert_eq!(utc_offset_of(1, -330, 0, 0), Some(5 * 3600 + 1800));
    assert_eq!(utc_offset_of(u32::MAX, 0, 0, 0), None);
    assert!(presenting_of(2) && presenting_of(3) && presenting_of(4));
    assert_eq!(metered_of(1, false, false), Some(false));
    assert_eq!(metered_of(2, false, false), Some(true));
    assert_eq!(metered_of(3, false, false), Some(true));
    assert_eq!(metered_of(0, false, false), None);
    assert_eq!(metered_of(1, false, true), Some(true));
    assert_eq!(metered_of(0, true, false), Some(true));
    assert!(!presenting_of(1) && !presenting_of(5) && !presenting_of(6) && !presenting_of(7));
    // A session is someone's only while active: not disconnected (4,
    // an RDP window closed) or listening (6).
    assert!(session_state_active(Some(0)) && session_state_active(None));
    assert!(!session_state_active(Some(4)) && !session_state_active(Some(6)));
}
