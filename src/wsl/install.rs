//! `wsl install`.

use super::*;

/// `--poll-interval-secs`: a number from the minimum to an hour. `Err` is
/// an invalid value, which is exit 3.
pub(crate) fn install_interval(raw: Option<&str>) -> Result<Option<u64>, String> {
    let min = crate::config::MIN_POLL_INTERVAL_SECS;
    match raw {
        None => Ok(None),
        Some(raw) => match raw.parse::<u64>() {
            Ok(n) if (min..=3600).contains(&n) => Ok(Some(n)),
            _ => Err(format!(
                "--poll-interval-secs must be at least {min} (and at most 3600), not {raw}: \
                 nothing was installed or changed"
            )),
        },
    }
}

pub(super) async fn install_cli(args: &[String]) -> WslResult<ExitCode> {
    let flags = parse_flags(
        args,
        &[
            "--poll-url",
            "--max-slots",
            "--poll-interval-secs",
            "--language",
            "--worker-name",
            "--smoke-image",
            "--rootfs",
            "--bin",
            "--wsl-memory",
            "--wsl-processors",
        ],
        &["--no-task", "--owner-consent"],
    )?;

    let poll_url = flags
        .get("--poll-url")
        .map(str::to_string)
        .or_else(|| std::env::var("SHUTUP_AND_RUN_POLL_URL").ok())
        .filter(|u| !u.trim().is_empty());
    // No URL: install everything, poll nothing. The doctor is the only work.
    // A URL and no token: step 6 keeps the token this machine already has, or
    // makes one, and the poll URL enrolls the machine the first time it asks.
    let given_token = std::env::var("SHUTUP_AND_RUN_POLL_TOKEN")
        .ok()
        .filter(|t| !t.is_empty());
    let count = |key: &str, range| {
        flags
            .get(key)
            .map(|_| parse_count(&flags, key, 1, range))
            .transpose()
    };
    // The same answer as `config set poll_interval_secs`: exit 3, and
    // nothing is installed or changed.
    let poll_interval_secs = match install_interval(flags.get("--poll-interval-secs")) {
        Ok(n) => n,
        Err(msg) => {
            eprintln!("shutup-and-run wsl: {msg}");
            eprintln!("hint: {}", crate::hints::hint("POLL_INTERVAL_TOO_LOW"));
            return Ok(ExitCode::from(crate::cli::EXIT_INVALID));
        }
    };
    let language = flags.get("--language").map(str::to_string);
    if let Some(other) = language.as_deref().filter(|l| !matches!(*l, "en" | "pt")) {
        eprintln!("shutup-and-run wsl: --language must be en or pt, not {other}: nothing was installed or changed");
        eprintln!("hint: {}", crate::hints::hint("INVALID_VALUE"));
        return Ok(ExitCode::from(crate::cli::EXIT_INVALID));
    }
    if let Some(language) = &language {
        crate::hints::set_language(language);
    }
    let mut options = InstallOptions {
        poll_url: poll_url.clone(),
        max_slots: count("--max-slots", 1..=256)?,
        poll_interval_secs,
        worker_name: flags.get("--worker-name").map(str::to_string),
        poll_token: given_token.clone(),
        language,
    };
    let computer = std::env::var("COMPUTERNAME").unwrap_or_else(|_| "windows-worker".to_string());
    let smoke_image = flags.get("--smoke-image").unwrap_or(DEFAULT_SMOKE_IMAGE);
    let wsl_wanted = (
        parse_wsl_memory_mb(&flags, "--wsl-memory")?,
        flags
            .get("--wsl-processors")
            .map(|_| parse_count(&flags, "--wsl-processors", 1, 1..=256))
            .transpose()?,
    );

    // The same checks the service applies, before anything is downloaded.
    crate::config::Settings::from_json_map(&install_config(None, &options, &computer, smoke_image))
        .map_err(|e| err(format!("the config these options make is invalid: {e}")))?;

    let data = data_dir();
    std::fs::create_dir_all(&data).map_err(|e| err(format!("{}: {e}", data.display())))?;

    println!("[1/8] WSL");
    let status = wsl_status()?;
    if !status.ok() {
        return Err(err(format!(
            "{}. Run `wsl --install --no-distribution` as administrator, reboot, and run this again.",
            status.one_line()
        )));
    }
    println!("    {}", status.one_line());
    // Before the distribution starts, so a PC with no WSL running yet gets
    // the limits from its first boot. `.wslconfig` is the user's and covers
    // every WSL2 distribution: a file that exists is reported on, not edited.
    let limits = wsl_limits(
        host_memory_bytes(),
        host_cpus(),
        read_wslconfig().as_deref(),
        wsl_wanted,
    );
    // Someone else's distribution (Docker Desktop, a developer's Ubuntu)
    // would be capped by the same file, so then it is the owner's call.
    let others: Vec<String> = list_distros()?
        .into_iter()
        .map(|d| d.name)
        .filter(|name| name != DISTRO)
        .collect();
    match wslconfig_path() {
        // Unless the operator named a size: then it was asked for.
        Some(path) if !path.exists() && !others.is_empty() && wsl_wanted == (None, None) => {
            println!(
                "    {} does not exist and was not written, because it would also limit {}: {}",
                path.display(),
                others.join(", "),
                limits.problems.join("; ")
            );
            println!("    to set the limits: {LIMITS_APPLY}");
        }
        Some(path) if !path.exists() => {
            apply_wsl_limits(&limits, true)?;
            // So the uninstall knows the file is the one written here.
            if let Ok(text) = std::fs::read(&path) {
                let _ = std::fs::create_dir_all(data_dir());
                let _ =
                    std::fs::write(data_dir().join(WSLCONFIG_MARK), hex(&Sha256::digest(&text)));
            }
            println!(
                "    wrote {}: memory={}MB, processors={}, autoMemoryReclaim=dropcache",
                path.display(),
                limits.budget.0,
                limits.budget.1
            );
        }
        Some(path) if limits.within() => {
            println!("    {} keeps WSL2 inside the budget", path.display())
        }
        Some(path) => {
            println!(
                "    {} exists and was not changed: {}",
                path.display(),
                limits.problems.join("; ")
            );
            println!("    to set the limits: {LIMITS_APPLY}");
        }
        None => println!("    USERPROFILE is unset; .wslconfig was not written"),
    }

    println!("[2/8] distribution {DISTRO}");
    let client = http_client()?;
    match our_distro()? {
        Some(d) if d.version == "2" => println!("    already registered ({})", d.state),
        Some(d) => {
            return Err(err(format!(
                "{DISTRO} is registered as WSL version {}. Run `shutup-and-run wsl uninstall` and install again.",
                d.version
            )))
        }
        None => {
            let rootfs = obtain_rootfs(&client, &flags).await?;
            let vhd = data.join("vhd");
            std::fs::create_dir_all(&vhd).map_err(|e| err(format!("{}: {e}", vhd.display())))?;
            let out = run(
                "wsl.exe",
                &[
                    "--import",
                    DISTRO,
                    &vhd.to_string_lossy(),
                    &rootfs.to_string_lossy(),
                    "--version",
                    "2",
                ],
                None,
                APT,
            )?;
            if !out.ok() {
                return Err(step_failed("wsl --import", "wsl --import", &out));
            }
            println!("    imported into {}", vhd.display());
        }
    }

    // On a re-install the task's supervisor would restart the old service in
    // the middle of apt, on the old config, and that service would still be
    // the one running at the end. End the task, then hold the supervisor's
    // own lock until step 7, so none can start in between.
    let _ = run("schtasks.exe", &["/End", "/TN", TASK_NAME], None, SHORT);
    let no_supervisor = wait_for_lock(
        &data.join(SUPERVISOR_LOCK),
        LOCK_TRIES,
        Duration::from_secs(1),
        kill_other_supervisors,
    )
    .map_err(|e| {
        err(format!(
            "a `shutup-and-run wsl serve` is still running and could not be ended ({e}). \
             Close it, or sign out and in again, and run this install again."
        ))
    })?;

    println!("[3/8] /etc/wsl.conf (no Windows drives, no interop, docker at boot)");
    put_file("/etc/wsl.conf", "644", render_wsl_conf().into_bytes())?;
    // A changed wsl.conf is read at the next start, and Microsoft documents
    // an eight second wait after terminate before that start.
    let _ = run("wsl.exe", &["--terminate", DISTRO], None, SHORT);
    std::thread::sleep(Duration::from_secs(8));

    println!("[4/8] docker engine inside the distribution (apt, a few minutes)");
    // One command per thing that can fail, so the error names the right one.
    for (what, script) in DOCKER_STEPS {
        let out = sh_in_distro(script, None, APT)?;
        if !out.ok() {
            return Err(step_failed(
                &format!("{what} inside {DISTRO}"),
                script,
                &out,
            ));
        }
    }
    println!("    installed and running");
    cap_journal();

    println!("[5/8] the Linux binary");
    let musl = obtain_musl(&client, &flags).await?;
    let bytes = std::fs::read(&musl).map_err(|e| err(format!("{}: {e}", musl.display())))?;
    put_file(INNER_BIN, "755", bytes)?;
    let help = in_distro(&[INNER_BIN, "--help"], None, DISTRO_START)?;
    if !help.ok() {
        return Err(step_failed(
            "running the Linux binary",
            &format!("{INNER_BIN} --help"),
            &help,
        ));
    }
    println!("    {INNER_BIN}");

    println!("[6/8] config.json and the serve script");
    // Step 3 terminated the distribution, so a service from an earlier
    // install should be gone. Make sure, before the file it read changes: a
    // survivor would keep running on the old config.
    let stop = stop_service_script(SERVICE_PROCESS);
    let out = sh_in_distro(&stop, None, DISTRO_START)?;
    if !out.ok() {
        return Err(step_failed("stopping the previous service", &stop, &out));
    }
    // The config this machine already has: config.json in the distribution,
    // else the settings of an install up to 0.2.4, else the copy kept on the
    // Windows side, which is what survives a `wsl reset`.
    let usable = |map: &JsonMap| crate::config::Settings::from_json_map(map).is_ok();
    let old = inner_text(INNER_CONFIG)
        .and_then(|text| crate::config::parse_json(&text).ok())
        .or_else(|| config_from_toml(&inner_text(OLD_CONFIG)?, existing_poll_token()))
        .or_else(host_backup);
    let has_poll_token = |map: Option<&JsonMap>| {
        map.and_then(|m| m.get("poll_token"))
            .and_then(|t| t.as_str())
            .is_some_and(is_token)
    };
    let mut config = install_config(old.as_ref(), &options, &computer, smoke_image);
    if old.is_some() && usable(&config) {
        println!("    kept the config this machine had");
    } else {
        if old.is_some() {
            println!(
                "    the config this machine had is not usable; starting from the factory one"
            );
        }
        config = install_config(None, &options, &computer, smoke_image);
    }
    let mut enrolling = false;
    if config.contains_key("poll_url") && !has_poll_token(Some(&config)) {
        enrolling = true;
        println!("    made a poll token for this machine");
        options.poll_token = Some(format!(
            "{}{}",
            crate::launcher::random_id(),
            crate::launcher::random_id()
        ));
        config = install_config(Some(&config), &options, &computer, smoke_image);
    }
    crate::config::Settings::from_json_map(&config)
        .map_err(|e| err(format!("the config is invalid: {e}")))?;
    let text = crate::config::to_text(&config);
    put_file(INNER_CONFIG, "600", text.clone().into_bytes())?;
    put_file(
        &format!("{INNER_CONFIG}.bak"),
        "600",
        text.clone().into_bytes(),
    )?;
    put_file(INNER_SERVE, "755", render_serve_script().into_bytes())?;
    // config.json is now the one source: the files of an older install go,
    // and so does the status the old service left, so the doctor below sees
    // only what the new service writes.
    let _ = sh_in_distro(
        &format!("rm -f {OLD_CONFIG} {INNER_ENV} {INNER_STATUS}"),
        None,
        SHORT,
    );
    save_host_backup(&text);
    println!("    {INNER_CONFIG} (600), {INNER_SERVE}");
    // Before the service starts, so its first assessment already has it.
    if flags.has("--owner-consent") {
        let args = [INNER_BIN, "safety", "authorize", "--owner-consent"];
        let out = in_distro(&args, None, SHORT)?;
        if !out.ok() {
            return Err(step_failed(
                "recording the owner's consent",
                &args.join(" "),
                &out,
            ));
        }
        println!("    recorded the owner's consent from the contract (safety: contract)");
    }
    // An earlier install may have banned this machine's own address by
    // sending a new token to an old service, and a ban outlives a restart.
    // This is `bans lift` as root inside the distribution, where the listener
    // is on localhost: it changes nothing for a caller from anywhere else.
    if let Ok(out) = in_distro(&[INNER_BIN, "bans", "lift", "127.0.0.1"], None, SHORT) {
        if out.ok() && out.text().contains("lifted") {
            println!("    lifted a ban on 127.0.0.1 left by an earlier install");
        }
    }

    // A config kept from before a reset may say passthrough is on while the
    // certificate went with the old distribution. Every job would then fail
    // to start, so it is turned off, and the owner imports the file again.
    let enabled = text.contains("\"certificate_enabled\": true");
    if enabled
        && !sh_in_distro(
            "test -f /etc/shutup-and-run/certificate/client.pfx",
            None,
            SHORT,
        )
        .is_ok_and(|out| out.ok())
    {
        let _ = in_distro(&[INNER_BIN, "certificate", "disable"], None, SHORT);
        let _ = refresh_host_backup();
        println!(
            "    certificate passthrough was on, and the certificate is not in this distribution: \
             turned off. Import it again with `shutup-and-run certificate set`."
        );
    }

    println!("[7/8] scheduled task {TASK_NAME} (at logon)");
    let exe = install_exe_copy(&data)?;
    // The new supervisor needs the lock this install has been holding.
    drop(no_supervisor);
    if flags.has("--no-task") {
        println!(
            "    skipped (--no-task). Run: \"{}\" wsl serve",
            exe.display()
        );
    } else {
        register_task(&exe)?;
        println!("    registered and started");
        std::thread::sleep(Duration::from_secs(5));
    }
    let listen = config["listen"]
        .as_str()
        .unwrap_or(INNER_LISTEN)
        .to_string();
    match write_shortcut(&listen) {
        Ok(path) => println!("    shortcut to the local page: {}", path.display()),
        Err(e) => println!("    no desktop shortcut ({e}); the page is http://{listen}/"),
    }

    println!("[8/8] doctor");
    let (checks, _) = doctor(smoke_image, INSTALL_SERVICE_WAIT_SECS)?;
    let (text, _) = report(&checks);
    print!("{text}");
    for check in checks
        .iter()
        .filter(|c| !c.ok && !c.soft && c.name == "poll")
    {
        println!(
            "note: the install is complete. {} The worker keeps trying and needs nothing done here.",
            check.detail
        );
    }
    if !install_healthy(&checks) {
        return Err(err(
            "the doctor found a problem. Follow the `hint:` lines, then `shutup-and-run doctor`.",
        ));
    }
    // Step 6 removed the old status file, so a service the doctor saw
    // running was started after it and read this install's config.
    if !flags.has("--no-task") && !service_answers(&checks) {
        return Err(err(
            "the service is not running with the config this install wrote. \
             See `shutup-and-run wsl logs`, then run this install again.",
        ));
    }
    println!();
    let slots = &config["max_slots"];
    let name = config["worker_name"].as_str().unwrap_or("?");
    match config.get("poll_url").and_then(|u| u.as_str()) {
        Some(url) => {
            println!(
                "done. The worker polls {} as {name} with {slots} slot(s).",
                host_of(url)
            );
            if enrolling {
                println!(
                    "This machine has a new token. It gets no work until the poll URL approves it."
                );
            }
        }
        None => println!(
            "done. No poll URL: the worker is idle. Give it one with\n    shutup-and-run config set poll_url URL --apply"
        ),
    }
    println!("page: http://{listen}/   config: shutup-and-run config show");
    println!("logs: shutup-and-run wsl logs");
    Ok(ExitCode::SUCCESS)
}
