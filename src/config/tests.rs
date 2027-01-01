use super::*;

#[test]
fn both_config_files_name_the_one_the_unit_reads() {
    let dir = std::env::temp_dir().join(format!("sar-both-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    std::fs::create_dir_all(&dir).unwrap();
    let unit = "[Service]\nExecStart=/usr/local/bin/shutup-and-run\nEnvironment=SHUTUP_AND_RUN_CONFIG=/etc/shutup-and-run/config.toml\nEnvironment=HOME=/root\n";
    std::fs::write(dir.join("config.json"), "{}").unwrap();
    assert_eq!(
        both_files(&dir, Some(unit)),
        None,
        "one file is not a warning"
    );
    std::fs::write(dir.join("config.toml"), "").unwrap();
    let detail = both_files(&dir, Some(unit)).unwrap();
    assert!(
        detail.ends_with("; the service reads config.toml"),
        "{detail}"
    );
    let detail = both_files(&dir, None).unwrap();
    assert!(detail.ends_with("; no unit names either"), "{detail}");
    let _ = std::fs::remove_dir_all(&dir);
}

fn env(pairs: &[(&str, &str)]) -> HashMap<String, String> {
    pairs
        .iter()
        .map(|(k, v)| ((*k).to_string(), (*v).to_string()))
        .collect()
}

#[test]
fn history_path_does_not_need_the_token() {
    // What the installer writes: the token is only in the systemd env file.
    let toml_text = r#"
            listen = "0.0.0.0:8787"
            max_slots = 2
            allowlist = ["alpine"]
            history_path = "/var/lib/elsewhere/jobs.sqlite"
        "#;
    assert!(Settings::from_toml_and_env(toml_text, &HashMap::new()).is_err());
    assert_eq!(
        Settings::history_path_from(toml_text, &HashMap::new()).unwrap(),
        PathBuf::from("/var/lib/elsewhere/jobs.sqlite")
    );
    assert_eq!(
        Settings::history_path_from("", &HashMap::new()).unwrap(),
        PathBuf::from(DEFAULT_HISTORY)
    );
    assert_eq!(
        Settings::history_path_from(
            toml_text,
            &env(&[("SHUTUP_AND_RUN_HISTORY_PATH", "/tmp/x.sqlite")])
        )
        .unwrap(),
        PathBuf::from("/tmp/x.sqlite")
    );
}

#[test]
fn env_overrides_file_and_rejects_unknown_fields() {
    let toml_text = r#"
            listen = "127.0.0.1:9"
            token = "token-from-the-file"
            max_slots = 2
            allowlist = ["alpine"]
            default_timeout_secs = 30
            max_timeout_secs = 60
        "#;
    let settings = Settings::from_toml_and_env(
        toml_text,
        &env(&[
            ("SHUTUP_AND_RUN_MAX_SLOTS", "4"),
            ("SHUTUP_AND_RUN_TOKEN", "token-from-the-env"),
            (
                "SHUTUP_AND_RUN_ALLOWLIST",
                "alpine, ghcr.io/owner/selenium-worker",
            ),
            ("SHUTUP_AND_RUN_HISTORY_DAYS", "0"),
            ("SHUTUP_AND_RUN_LOG_LINES", "50"),
        ]),
    )
    .unwrap();
    assert_eq!(settings.max_slots, 4);
    assert!(settings.token.matches("token-from-the-env"));
    assert!(!settings.token.matches("token-from-the-file"));
    assert_eq!(settings.allowlist.len(), 2);
    assert_eq!(settings.history_days, 0);
    assert_eq!(settings.log_lines, 50);
    assert_eq!(settings.prune_interval, Duration::ZERO);
    assert_eq!(
        settings.listen,
        "127.0.0.1:9".parse::<SocketAddr>().unwrap()
    );

    let bad = r#"
            listen = "127.0.0.1:9"
            token = "token-from-the-file"
            max_slots = 1
            allowlist = ["alpine"]
            typo = 1
        "#;
    assert!(Settings::from_toml_and_env(bad, &HashMap::new()).is_err());
}

#[test]
fn requires_token_slots_and_allowlist() {
    assert!(Settings::from_toml_and_env("", &HashMap::new()).is_err());
    let short = r#"
            token = "short"
            max_slots = 1
            allowlist = ["alpine"]
        "#;
    assert!(Settings::from_toml_and_env(short, &HashMap::new()).is_err());
}

fn base_toml(extra: &str) -> String {
    format!(
        r#"
            token = "token-from-the-file"
            max_slots = 1
            allowlist = ["alpine"]
            {extra}
            "#
    )
}

#[test]
fn poll_is_off_unless_configured_and_token_is_env_only() {
    let settings = Settings::from_toml_and_env(&base_toml(""), &HashMap::new()).unwrap();
    assert!(settings.poll_url.is_none());
    assert!(settings.poll_token.is_none());
    assert_eq!(settings.poll_interval, Duration::from_secs(30));
    assert_eq!(settings.poll_interval_raised_from, None);

    let settings = Settings::from_toml_and_env(
        &base_toml(""),
        &env(&[("SHUTUP_AND_RUN_POLL_TOKEN", "short")]),
    )
    .unwrap();
    assert!(settings.poll_url.is_none());
    assert!(settings.poll_token.is_none());

    let settings = Settings::from_toml_and_env(
        &base_toml("poll_url = \"https://jobs.example/poll\"\npoll_interval_secs = 45"),
        &env(&[
            ("SHUTUP_AND_RUN_POLL_URL", "http://127.0.0.1:9/poll"),
            ("SHUTUP_AND_RUN_POLL_TOKEN", "poll-token-value-ok"),
        ]),
    )
    .unwrap();
    assert_eq!(
        settings.poll_url.as_deref(),
        Some("http://127.0.0.1:9/poll")
    );
    assert_eq!(settings.poll_interval, Duration::from_secs(45));
    assert_eq!(
        settings.poll_token.as_ref().map(PollToken::as_str),
        Some("poll-token-value-ok")
    );
    assert_eq!(format!("{:?}", settings.poll_token), "Some(PollToken(***))");

    let in_file = base_toml("poll_token = \"poll-token-value-ok\"");
    assert!(Settings::from_toml_and_env(&in_file, &HashMap::new()).is_err());
    assert!(Settings::from_toml_and_env(
        &base_toml("poll_url = \"http://127.0.0.1:9/poll\""),
        &env(&[("SHUTUP_AND_RUN_POLL_TOKEN", "short")]),
    )
    .is_err());
    assert!(Settings::from_toml_and_env(
        &base_toml("poll_url = \"http://user:pass@127.0.0.1:9/poll\""),
        &HashMap::new(),
    )
    .is_err());
    assert!(
        Settings::from_toml_and_env(&base_toml("poll_interval_secs = 0"), &HashMap::new(),)
            .is_err()
    );
}

#[test]
fn poll_any_image_needs_poll_url_and_lets_the_allowlist_be_empty() {
    let settings = Settings::from_toml_and_env(&base_toml(""), &HashMap::new()).unwrap();
    assert!(!settings.poll_any_image);

    let err = Settings::from_toml_and_env(&base_toml("poll_any_image = true"), &HashMap::new())
        .unwrap_err();
    assert!(err.to_string().contains("poll_url"), "{err}");

    let no_list = r#"
            token = "token-from-the-file"
            max_slots = 1
            allowlist = []
            poll_url = "http://127.0.0.1:9/poll"
            poll_any_image = true
            "#;
    let settings = Settings::from_toml_and_env(no_list, &HashMap::new()).unwrap();
    assert!(settings.poll_any_image);
    assert!(settings.allowlist.is_empty());

    // Without the flag an empty list is still refused, from the file and from the environment.
    let still_required = r#"
            token = "token-from-the-file"
            max_slots = 1
            allowlist = []
            poll_url = "http://127.0.0.1:9/poll"
            "#;
    assert!(Settings::from_toml_and_env(still_required, &HashMap::new()).is_err());
    assert!(Settings::from_toml_and_env(
        &base_toml(""),
        &env(&[("SHUTUP_AND_RUN_ALLOWLIST", " , ")]),
    )
    .is_err());
    let settings = Settings::from_toml_and_env(
        &base_toml("poll_url = \"http://127.0.0.1:9/poll\""),
        &env(&[
            ("SHUTUP_AND_RUN_ALLOWLIST", " , "),
            ("SHUTUP_AND_RUN_POLL_ANY_IMAGE", "1"),
        ]),
    )
    .unwrap();
    assert!(settings.allowlist.is_empty());
    assert!(settings.poll_any_image);
}

#[test]
fn the_server_profile_is_asked_for_by_name_and_sets_its_own_defaults() {
    use crate::resources::{memory_total, server_min_free_memory, GIB};
    let load = |extra: &str| Settings::from_toml_and_env(&base_toml(extra), &env(&[]));
    // Nothing changes without it: a Linux machine, a Windows one.
    for extra in ["worker_os = \"linux\"", "worker_os = \"windows\""] {
        let plain = load(extra).unwrap();
        assert!(!plain.server, "{extra}");
        assert_eq!(plain.max_starting, None);
        assert_eq!(plain.default_job_shm, None);
        assert_eq!(plain.pull_policy, PullPolicy::Always);
        assert!(plain.cleanup_hours.is_none());
        assert!(plain.container_log_limit.is_none());
        assert_eq!(plain.max_jobs_per_key, 2);
        assert_eq!(plain.history_rows(), crate::launcher::MAX_HISTORY_ROWS);
        assert!(!plain.screen_view && !plain.quick_scripts, "{extra}");
    }
    let server = load("resource_profile = \"server\"").unwrap();
    assert!(server.server && !server.shared_pc && server.commits_memory());
    assert_eq!(server.max_job_cpus, Some(1.0));
    assert_eq!(server.max_job_memory, Some(3 * GIB / 2));
    assert_eq!(
        server.max_job_memory_default,
        Some(crate::resources::MemoryDefault::Profile)
    );
    assert_eq!(server.default_job_shm, Some(GIB));
    assert_eq!(
        server.min_free_memory,
        server_min_free_memory(memory_total())
    );
    assert_eq!(server.min_free_disk, 10 * GIB);
    assert_eq!(server.max_starting, Some(5));
    assert_eq!(server.history_rows(), crate::launcher::SERVER_HISTORY_ROWS);
    assert_eq!(server_min_free_memory(Some(128 * GIB)), 8 * GIB);
    assert_eq!(server_min_free_memory(Some(16 * GIB)), 2 * GIB);
    assert_eq!(crate::status::Limits::of(&server).profile, "server");
    // Push only, images prepared ahead, a cleanup on Sunday night.
    assert_eq!(server.pull_policy, PullPolicy::Never);
    assert_eq!(server.cleanup_hours.as_ref().unwrap().text, "01-02; 13-14");
    assert_eq!(server.container_log_limit, Some(500 * 1024 * 1024));
    assert!(server.poll_url.is_none());
    // The owner's machine: its jobs' screens are on unless set off.
    assert!(server.screen_view);
    assert!(server.quick_scripts);
    assert!(
        !load("resource_profile = \"server\"\nscreen_view = false")
            .unwrap()
            .screen_view
    );

    // Each figure can be set; 0 turns the start limit and the shm off.
    let set = load(
            "resource_profile = \"server\"\nmax_starting = 0\nmax_jobs_per_key = 1\ndefault_job_shm = \"0\"\npull_policy = \"missing\"\nmax_job_memory = \"2g\"",
        )
        .unwrap();
    assert_eq!((set.max_starting, set.default_job_shm), (None, None));
    assert_eq!(set.max_jobs_per_key, 1);
    assert_eq!(set.pull_policy, PullPolicy::Missing);
    assert_eq!(set.max_job_memory, Some(2 * GIB));
    let from_env = Settings::from_toml_and_env(
        &base_toml(""),
        &env(&[
            ("SHUTUP_AND_RUN_RESOURCE_PROFILE", "server"),
            ("SHUTUP_AND_RUN_MAX_STARTING", "8"),
        ]),
    )
    .unwrap();
    assert_eq!((from_env.server, from_env.max_starting), (true, Some(8)));
    // No way to turn the poll on: from the environment either.
    let err = Settings::from_toml_and_env(
        &base_toml(""),
        &env(&[
            ("SHUTUP_AND_RUN_RESOURCE_PROFILE", "server"),
            ("SHUTUP_AND_RUN_POLL_URL", "https://jobs.example/poll"),
        ]),
    )
    .unwrap_err();
    assert!(err.0.contains("pushes only"), "{err:?}");
    let nightly =
        load("resource_profile = \"server\"\ncleanup_hours = \"01-03\"\npull_policy = \"always\"")
            .unwrap();
    assert_eq!(nightly.cleanup_hours.unwrap().text, "01-03");
    assert_eq!(nightly.pull_policy, PullPolicy::Always);
    let never = load("resource_profile = \"server\"\ncontainer_log_limit = \"0\"").unwrap();
    assert_eq!(never.container_log_limit, None);

    for (extra, message) in [
        (
            "worker_os = \"windows\"\nresource_profile = \"server\"",
            "not for worker_os windows",
        ),
        ("max_starting = 300", "max_starting must be"),
        ("max_jobs_per_key = 0", "max_jobs_per_key must be"),
        ("pull_policy = \"sometimes\"", "pull_policy must be"),
        (
            "container_log_limit = \"1g\"",
            "container_log_limit is for a Linux server",
        ),
        (
            "resource_profile = \"server\"\ncontainer_log_limit = \"1m\"",
            "at least 50m",
        ),
        (
            "cleanup_hours = \"01-03\"",
            "cleanup_hours is for resource_profile server",
        ),
        (
            "resource_profile = \"server\"\ncleanup_hours = \"25-03\"",
            "cleanup_hours \"25-03\"",
        ),
        (
            "resource_profile = \"server\"\npoll_url = \"https://jobs.example/poll\"",
            "poll_url is not for resource_profile server",
        ),
        (
            "default_job_shm = \"big\"",
            "default_job_shm must be a size",
        ),
    ] {
        let err = load(extra).unwrap_err().0;
        assert!(err.contains(message), "{extra}: {err}");
    }
}

#[test]
fn reach_is_for_a_server_only_and_its_error_never_shows_the_line() {
    let line = "sars://vm-3:a-secret-of-the-test-0001@relay.example.com:7000?token=servers-token-of-the-test";
    let load = |extra: &str, reach: &str| {
        Settings::from_toml_and_env(&base_toml(extra), &env(&[("SHUTUP_AND_RUN_REACH", reach)]))
    };
    let err = load("worker_os = \"linux\"", line).unwrap_err().0;
    assert!(
        err.contains("reach is for resource_profile server"),
        "{err}"
    );
    let server = load("resource_profile = \"server\"", line).unwrap();
    let reach = server.reach.expect("reach");
    assert_eq!(reach.url(), "https://relay.example.com:7000/s/vm-3");
    let err = load(
        "resource_profile = \"server\"",
        "sars://vm-3@relay.example.com:7000?token=x-secret-x",
    )
    .unwrap_err()
    .0;
    assert!(!err.contains("x-secret-x"), "{err}");
}

#[test]
fn the_shared_pc_profile_is_the_default_on_windows_and_each_figure_can_be_set() {
    use crate::resources::{memory_total, shared_pc_memory, GIB};
    let load = |extra: &str| Settings::from_toml_and_env(&base_toml(extra), &env(&[]));
    // A Linux machine without the key is as it was before the profile existed.
    let plain = load("worker_os = \"linux\"").unwrap();
    assert!(!plain.shared_pc);
    assert_eq!((plain.max_job_cpus, plain.max_job_memory), (None, None));
    assert_eq!((plain.min_free_memory, plain.min_free_disk), (0, 0));

    // A Windows machine is a shared PC unless its config says otherwise.
    let memory = shared_pc_memory(memory_total());
    for extra in [
        "worker_os = \"windows\"",
        "resource_profile = \"shared-pc\"",
    ] {
        let shared = load(extra).unwrap();
        assert!(shared.shared_pc, "{extra}");
        assert_eq!(shared.max_job_cpus, Some(1.0));
        assert_eq!(shared.max_job_memory, Some(memory));
        assert_eq!(shared.min_free_memory, memory);
        assert_eq!(shared.min_free_disk, 5 * GIB);
        let from = Some(crate::resources::shared_pc_memory_default(memory_total()));
        assert_eq!(shared.max_job_memory_default, from);
        assert_eq!(shared.min_free_memory_default, from);
    }
    assert!(memory <= 3 * GIB / 2, "1.5 GiB at most: {memory}");
    let opted_out = load("worker_os = \"windows\"\nresource_profile = \"none\"").unwrap();
    assert!(!opted_out.shared_pc);
    assert_eq!(opted_out.max_job_memory, None);

    // Each figure on its own, under either profile; 0 turns a check off.
    let set = load(
            "resource_profile = \"shared-pc\"\nmax_job_cpus = \"0.5\"\nmax_job_memory = \"512m\"\nmin_free_memory = \"0\"\nmin_free_disk = \"1g\"",
        )
        .unwrap();
    assert_eq!(set.max_job_cpus, Some(0.5));
    assert_eq!(set.max_job_memory, Some(512 * 1024 * 1024));
    // A figure the config sets has no default to explain.
    assert_eq!(
        (set.max_job_memory_default, set.min_free_memory_default),
        (None, None)
    );
    assert_eq!((set.min_free_memory, set.min_free_disk), (0, GIB));
    let only_one = load("worker_os = \"linux\"\nmax_job_memory = \"4g\"").unwrap();
    assert_eq!(only_one.max_job_memory, Some(4 * GIB));
    assert_eq!(only_one.max_job_cpus, None);
    let from_env = Settings::from_toml_and_env(
        &base_toml(""),
        &env(&[("SHUTUP_AND_RUN_RESOURCE_PROFILE", "shared-pc")]),
    )
    .unwrap();
    assert!(from_env.shared_pc);

    for (bad, why) in [
        ("resource_profile = \"gaming\"", "resource_profile must be"),
        ("max_job_cpus = \"0\"", "max_job_cpus must be"),
        ("max_job_cpus = \"200\"", "max_job_cpus must be"),
        ("max_job_cpus = \"two\"", "max_job_cpus must be"),
        ("max_job_memory = \"0\"", "at least 6m"),
        ("max_job_memory = \"1m\"", "at least 6m"),
        ("max_job_memory = \"lots\"", "max_job_memory must be a size"),
        (
            "min_free_memory = \"-1g\"",
            "min_free_memory must be a size",
        ),
        ("min_free_disk = \"five\"", "min_free_disk must be a size"),
    ] {
        let refused = load(bad).unwrap_err().to_string();
        assert!(refused.contains(why), "{bad}: {refused}");
    }
}

/// A config.json written before these keys existed still loads, and on
/// Windows it gets the profile without being rewritten.
#[test]
fn a_config_json_from_before_the_profile_still_loads() {
    let mut old = default_map();
    old.insert("worker_os".into(), "windows".into());
    old.insert("max_slots".into(), 2.into());
    let settings = Settings::from_json_map(&old).unwrap();
    assert!(settings.shared_pc);
    assert_eq!(settings.max_slots, 2);
    assert_eq!(settings.max_job_cpus, Some(1.0));
    let mut linux = default_map();
    linux.insert("worker_os".into(), "linux".into());
    assert!(!Settings::from_json_map(&linux).unwrap().shared_pc);
    // A factory reset drops the figures and keeps the machine's identity.
    old.insert("max_job_memory".into(), "8g".into());
    let reset = reset_map(Some(&old));
    assert!(!reset.contains_key("max_job_memory"));
    assert_eq!(reset["worker_os"], "windows");
    assert!(Settings::from_json_map(&reset).unwrap().shared_pc);
}

#[test]
fn the_poll_interval_has_one_minimum_old_configs_still_load_and_new_ones_are_refused() {
    assert_eq!(MIN_POLL_INTERVAL_SECS, 30);
    assert_eq!(DEFAULT_POLL_INTERVAL, MIN_POLL_INTERVAL_SECS);
    // An installed config from a release that allowed 2 s: the worker
    // starts, runs on the minimum, and remembers what was asked.
    for (text, env_pairs) in [
        ("poll_interval_secs = 2", vec![]),
        ("", vec![("SHUTUP_AND_RUN_POLL_INTERVAL_SECS", "2")]),
    ] {
        let old = Settings::from_toml_and_env(&base_toml(text), &env(&env_pairs)).unwrap();
        assert_eq!(old.poll_interval, Duration::from_secs(30));
        assert_eq!(old.poll_interval_raised_from, Some(2));
    }
    let mut map = default_map();
    map.insert("poll_interval_secs".into(), 2.into());
    let old = Settings::from_json_map(&map).unwrap();
    assert_eq!(
        (old.poll_interval.as_secs(), old.poll_interval_raised_from),
        (30, Some(2))
    );
    // At and above the minimum nothing is raised. Zero and too long stay invalid.
    for ok in [30u64, 31, 3600] {
        map.insert("poll_interval_secs".into(), ok.into());
        let s = Settings::from_json_map(&map).unwrap();
        assert_eq!(
            (s.poll_interval.as_secs(), s.poll_interval_raised_from),
            (ok, None)
        );
    }
    for bad in [0u64, 3601] {
        map.insert("poll_interval_secs".into(), bad.into());
        assert!(Settings::from_json_map(&map)
            .unwrap_err()
            .to_string()
            .contains("between 30 and 3600"));
    }

    // Writing: a new value under the minimum is refused and the file stays.
    let dir = std::env::temp_dir().join(format!("sar-poll-min-{}", std::process::id()));
    let _ = std::fs::remove_dir_all(&dir);
    let path = dir.join("config.json");
    let mut fresh = default_map();
    save_json(&path, &fresh).unwrap();
    let before = std::fs::read_to_string(&path).unwrap();
    for low in [1u64, 2, 29] {
        fresh.insert("poll_interval_secs".into(), low.into());
        let refused = save_json(&path, &fresh).unwrap_err().to_string();
        assert!(refused.contains("at least 30") && refused.contains(&low.to_string()));
        assert_eq!(std::fs::read_to_string(&path).unwrap(), before);
    }
    fresh.insert("poll_interval_secs".into(), 30.into());
    save_json(&path, &fresh).unwrap();

    // An old file that already holds 2 is not locked: the next write of
    // any key carries the interval up to the minimum, once.
    let mut old = default_map();
    old.insert("poll_interval_secs".into(), 2.into());
    std::fs::write(&path, to_text(&old)).unwrap();
    assert_eq!(
        Settings::load_json(&path).poll_interval_raised_from,
        Some(2)
    );
    assert!(Settings::load_json(&path).config_warning.is_none());
    old.insert("max_slots".into(), 2.into());
    save_json(&path, &old).unwrap();
    let saved = read_json(&path).unwrap();
    assert_eq!(
        (
            saved["poll_interval_secs"].as_u64(),
            saved["max_slots"].as_u64()
        ),
        (Some(30), Some(2))
    );
    // But not to another value under it.
    old.insert("poll_interval_secs".into(), 5.into());
    assert!(save_json(&path, &old).is_err());
    let _ = std::fs::remove_dir_all(&dir);
}

#[test]
fn worker_name_and_os_default_and_validate() {
    let settings = Settings::from_toml_and_env(&base_toml(""), &HashMap::new()).unwrap();
    assert!(!settings.worker_name.is_empty());
    assert!(!settings.worker_name.contains(' '));
    assert_eq!(settings.worker_os, "linux");

    let settings = Settings::from_toml_and_env(
        &base_toml("worker_name = \"desk-07\"\nworker_os = \"windows\""),
        &env(&[("SHUTUP_AND_RUN_WORKER_NAME", "desk-08")]),
    )
    .unwrap();
    assert_eq!(settings.worker_name, "desk-08");
    assert_eq!(settings.worker_os, "windows");

    for bad in ["", "has space", "a\"quote", &"x".repeat(65)] {
        let toml_text = base_toml(&format!("worker_name = {}", serde_json::json!(bad)));
        assert!(
            Settings::from_toml_and_env(&toml_text, &HashMap::new()).is_err(),
            "{bad:?} was accepted"
        );
    }
    assert_eq!(validate_worker_field("worker_os", " wsl ").unwrap(), "wsl");
}

#[test]
fn the_robots_folders_are_a_servers_and_on_from_the_start() {
    use crate::robotfiles::Share;
    let load = |extra: &str| {
        let text = base_toml(&format!("resource_profile = \"server\"\n{extra}"));
        Settings::from_toml_and_env(&text, &env(&[]))
    };
    // 1.3.0: nobody enters a machine to have them, and the least it gives.
    let least = load("").unwrap().robot_files.unwrap();
    assert_eq!((least.max, least.days), (Share::Bytes(512 << 20), 60));
    let off = load("robot_files = false").unwrap();
    assert_eq!(off.robot_files, None);
    assert!(!off.robot_files_config.unwrap().on);
    let plain = Settings::from_toml_and_env(&base_toml(""), &env(&[])).unwrap();
    assert_eq!((plain.robot_files, plain.robot_files_config), (None, None));
    let on = load("robot_files = true").unwrap().robot_files.unwrap();
    assert_eq!((on.max, on.days), (Share::Percent(20), 60));
    assert_eq!(on.dir, PathBuf::from(crate::robotfiles::DEFAULT_DIR));
    let more = "robot_files = true\nrobot_files_max = \"100g\"\nrobot_files_days = 0";
    let more = load(more).unwrap().robot_files.unwrap();
    assert_eq!((more.max, more.days), (Share::Bytes(100 << 30), 0));
    for (bad, says) in [
        (
            "robot_files_dir = \"/\"",
            "robot_files_dir is the full path",
        ),
        (
            "robot_files_dir = \"storage\"",
            "robot_files_dir is the full path",
        ),
        ("robot_files_max = \"95%\"", "1% to 90%"),
        ("robot_files_max = \"100m\"", "at least 512m"),
        ("robot_files_days = 4000", "at most 3650"),
    ] {
        let err = load(bad).unwrap_err().to_string();
        assert!(err.contains(says), "{bad}: {err}");
    }
    let elsewhere = Settings::from_toml_and_env(&base_toml("robot_files = true"), &env(&[]));
    assert!(elsewhere
        .unwrap_err()
        .to_string()
        .contains("resource_profile server"));
}

#[test]
fn the_windows_exe_as_a_server_runs_scripts_from_addresses_it_lists() {
    let env = |extra: &[(&str, &str)]| {
        let mut env: HashMap<String, String> = extra
            .iter()
            .map(|(k, v)| (k.to_string(), v.to_string()))
            .collect();
        env.insert(TEST_WINDOWS_EXE.into(), String::new());
        env
    };
    let base = "token = \"test-token-value-ok\"\nmax_slots = 2\nhistory_path = 'C:/sar/jobs.sqlite'\nworker_os = \"windows\"\nresource_profile = \"server\"\n";
    let server = Settings::from_toml_and_env(
        &format!("{base}allowlist = [\"https://scripts.example.com/rpa/\"]"),
        &env(&[]),
    )
    .unwrap();
    assert!(server.scripts && server.server && !server.shared_pc);
    // 0.4.2: what the machine has, by its slots, and not a Linux figure.
    let total = crate::resources::memory_total();
    assert_eq!(
        server.min_free_memory,
        crate::resources::windows_server_min_free_memory(total)
    );
    let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
    let (cpu, memory) =
        crate::resources::windows_server_job(total, cpus, 2, server.min_free_memory);
    assert_eq!(server.max_job_cpus, Some(cpu));
    assert_eq!(server.max_job_memory, Some(memory));
    assert_eq!(server.pull_policy, PullPolicy::Always);
    assert_eq!(server.default_job_shm, None);
    assert!(!server.screen_view);
    assert_eq!(server.python, "python");
    assert_eq!(server.scripts_dir, Path::new("C:/sar").join("scripts"));
    let named = Settings::from_toml_and_env(
            &format!("{base}allowlist = [\"https://scripts.example.com/rpa/\"]\npython = 'C:/venv/python.exe'\nscripts_dir = 'D:/rpa'"),
            &env(&[]),
        )
        .unwrap();
    assert_eq!(named.python, "C:/venv/python.exe");
    assert_eq!(named.scripts_dir, Path::new("D:/rpa"));
    assert_eq!(named.local_scripts, None);
    let list = "allowlist = [\"https://scripts.example.com/rpa/\"]";
    let own = Settings::from_toml_and_env(
        &format!("{base}{list}\nlocal_scripts = 'C:/robos/scripts'"),
        &env(&[]),
    )
    .unwrap();
    assert!(own.local_scripts.is_some());
    assert_eq!((own.local_outputs, own.remote_restart), (None, true));
    let more = "local_outputs = 'C:/robos/saida'\nremote_restart = true";
    let more = Settings::from_toml_and_env(&format!("{base}{list}\n{more}"), &env(&[])).unwrap();
    assert!(more.local_outputs.is_some() && more.remote_restart);
    for bad in ["local_outputs = 'C:/'", "local_outputs = '//nas/x'"] {
        let text = format!("{base}{list}\n{bad}");
        assert!(Settings::from_toml_and_env(&text, &env(&[])).is_err());
    }
    // The server's own folder, one above it and one inside it.
    for (folder, taken) in [
        ("C:/Users/rpa", false),
        ("c:/users/RPA/sar", false),
        ("C:/Users/rpa/sar/job-secrets", false),
        ("C:/Users/rpa/sar-out", true),
    ] {
        let text = format!("{base}{list}\nlocal_outputs = '{folder}'");
        let at = env(&[(
            "SHUTUP_AND_RUN_HISTORY_PATH",
            "C:/Users/rpa/sar/jobs.sqlite",
        )]);
        assert_eq!(
            Settings::from_toml_and_env(&text, &at).is_ok(),
            taken,
            "{folder}"
        );
    }
    assert!(Settings::from_toml_and_env(
        &format!("{base}{list}\nlocal_scripts = 'C:/'"),
        &env(&[])
    )
    .is_err());
    // An image is not an address, and a folder must say it is one.
    for list in ["[\"alpine\"]", "[\"https://scripts.example.com/rpa\"]"] {
        let err = Settings::from_toml_and_env(&format!("{base}allowlist = {list}"), &env(&[]))
            .unwrap_err();
        assert!(err.0.contains("allowlist entry"), "{err:?}");
    }
    // A Windows PC that is not the server keeps its images, and the
    // two keys of scripts are refused there and on Linux.
    let pc = Settings::from_toml_and_env(
            "token = \"test-token-value-ok\"\nmax_slots = 1\nallowlist = [\"alpine\"]\nworker_os = \"windows\"\nhistory_path = 'C:/sar/jobs.sqlite'",
            &env(&[]),
        )
        .unwrap();
    assert!(!pc.scripts && pc.shared_pc);
    let err = Settings::from_toml_and_env(
            "token = \"test-token-value-ok\"\nmax_slots = 1\nallowlist = [\"alpine\"]\npython = 'python3'\nhistory_path = '/tmp/x.sqlite'",
            &HashMap::new(),
        )
        .unwrap_err();
    assert!(err.0.contains("for a Windows server"), "{err:?}");
}
