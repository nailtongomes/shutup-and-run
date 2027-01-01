//! `wsl update`, and what it stops and starts again.

use super::*;

/// The version the Linux binary at `path` in the distribution says it is.
pub(super) fn inner_version(path: &str) -> Option<String> {
    let out = in_distro(&[path, "version", "--json"], None, DISTRO_START).ok()?;
    let answer: serde_json::Value = serde_json::from_str(out.text().trim()).ok()?;
    answer["version"].as_str().map(str::to_string)
}

/// The .exe and the binary in the distribution are one release. A new .exe
/// over an old distribution is what an update that stopped halfway leaves.
pub(crate) fn version_check(exe: &str, inner: Option<&str>) -> Check {
    match inner {
        Some(v) if v == exe => check("version", true, format!("{exe} on Windows and in {DISTRO}")),
        Some(v) => check(
            "version",
            false,
            format!("this .exe is {exe}; the binary in {DISTRO} is {v}"),
        )
        .coded("VERSION_MISMATCH"),
        None => check(
            "version",
            false,
            format!("this .exe is {exe}; the binary in {DISTRO} did not say its version"),
        )
        .coded("VERSION_MISMATCH"),
    }
}

/// Where GitHub sends a request for the newest release: `.../tag/v0.2.25`.
pub(super) const LATEST_URL: &str =
    "https://github.com/nailtongomes/shutup-and-run/releases/latest";

/// The version of the newest release, from where `LATEST_URL` points.
/// None when GitHub does not answer within a few seconds: then the doctor
/// says nothing about it.
pub(super) async fn latest_release() -> Option<String> {
    let client = reqwest::Client::builder()
        .redirect(reqwest::redirect::Policy::none())
        .timeout(Duration::from_secs(5))
        .user_agent(concat!("shutup-and-run/", env!("CARGO_PKG_VERSION")))
        .build()
        .ok()?;
    let response = client.head(LATEST_URL).send().await.ok()?;
    let location = response.headers().get(reqwest::header::LOCATION)?;
    version_in_location(location.to_str().ok()?)
}

/// `0.2.25` from `https://github.com/o/r/releases/tag/v0.2.25`.
pub(crate) fn version_in_location(location: &str) -> Option<String> {
    let version = location.rsplit('/').next()?.strip_prefix('v')?;
    version_parts(version).map(|_| version.to_string())
}

pub(super) fn version_parts(version: &str) -> Option<(u64, u64, u64)> {
    let mut parts = version.split('.').map(|p| p.parse::<u64>().ok());
    match (parts.next(), parts.next(), parts.next(), parts.next()) {
        (Some(Some(a)), Some(Some(b)), Some(Some(c)), None) => Some((a, b, c)),
        _ => None,
    }
}

/// A warning when a newer release than this .exe is out. Nothing when
/// GitHub was not reached.
pub(crate) fn update_check(exe: &str, latest: Option<&str>) -> Option<Check> {
    let latest = latest?;
    let newer = matches!(
        (version_parts(latest), version_parts(exe)),
        (Some(l), Some(e)) if l > e
    );
    Some(if newer {
        soft(
            "update",
            false,
            format!("{latest} is out; this PC runs {exe}"),
        )
        .coded("UPDATE_AVAILABLE")
    } else {
        soft("update", true, format!("{exe} is the newest release"))
    })
}

// ---------------------------------------------------------------------------
// update

/// `wsl update`: the Linux half of an update, after `install.ps1` put the new
/// .exe in place. Only the binary changes, so the config, the poll token, the
/// history and Docker stay as they are, and no apt runs. The old binary is
/// kept until the new service has written its status; a failure puts it back
/// and starts the worker again on it.
pub(super) async fn update_cli(args: &[String]) -> WslResult<ExitCode> {
    let flags = parse_flags(args, &["--bin"], &[])?;
    let version = env!("CARGO_PKG_VERSION");
    let task =
        run("schtasks.exe", &["/Query", "/TN", TASK_NAME], None, SHORT).is_ok_and(|out| out.ok());
    // A broken WSL lists no distribution, so it is asked first.
    let wsl = match wsl_status() {
        Ok(out) if out.ok() => our_distro().map_err(|e| e.to_string()),
        Ok(out) => Err(out.one_line()),
        Err(e) => Err(e.to_string()),
    };
    match wsl {
        Ok(Some(_)) => {}
        Ok(None) => {
            println!("no {DISTRO} distribution here: the .exe is {version} and there is nothing else to update.");
            println!("to install the worker: shutup-and-run wsl install");
            restart_task(task);
            return Ok(ExitCode::SUCCESS);
        }
        Err(e) => {
            println!("WSL does not answer ({e}): only the .exe is {version}.");
            println!("when WSL works again: shutup-and-run wsl update");
            // The logon task, if there is one, runs the new .exe from now on.
            restart_task(task);
            return Ok(ExitCode::SUCCESS);
        }
    }
    let data = data_dir();
    std::fs::create_dir_all(&data).map_err(|e| err(format!("{}: {e}", data.display())))?;

    println!("[1/4] stopping the worker");
    let _ = run("schtasks.exe", &["/End", "/TN", TASK_NAME], None, SHORT);
    let lock = wait_for_lock(
        &data.join(SUPERVISOR_LOCK),
        LOCK_TRIES,
        Duration::from_secs(1),
        kill_other_supervisors,
    )
    .map_err(|e| {
        err(format!(
            "a `shutup-and-run wsl serve` is still running and could not be ended ({e}). \
             Sign out and in again, and run this update again."
        ))
    })?;
    // Running jobs get SIGTERM and 10 seconds, as with `wsl stop`.
    let _ = sh_in_distro(&graceful_stop_script(10), None, DISTRO_START);
    let stop = stop_service_script(SERVICE_PROCESS);
    match sh_in_distro(&stop, None, DISTRO_START) {
        Ok(out) if out.ok() => {}
        other => {
            drop(lock);
            restart_task(task);
            return Err(match other {
                Ok(out) => step_failed("stopping the service", &stop, &out),
                Err(e) => e,
            });
        }
    }

    cap_journal();

    println!("[2/4] the Linux binary {version}");
    let new = format!("{INNER_BIN}.new");
    let staged = async {
        let musl = obtain_musl(&http_client()?, &flags).await?;
        let bytes = std::fs::read(&musl).map_err(|e| err(format!("{}: {e}", musl.display())))?;
        put_file(&new, "755", bytes)?;
        match inner_version(&new) {
            Some(v) if v == version => Ok(()),
            other => Err(err(format!(
                "the downloaded binary says it is {}, not {version}",
                other.as_deref().unwrap_or("nothing")
            ))),
        }
    }
    .await;
    if let Err(e) = staged {
        let _ = sh_in_distro(&format!("rm -f {new}"), None, SHORT);
        drop(lock);
        restart_task(task);
        return Err(err(format!(
            "{e}. Nothing was changed; the worker runs as before."
        )));
    }
    // The status file goes too, so the one read below is the new service's.
    let swap = format!(
        "cp -p {INNER_BIN} {INNER_BIN}.old && mv -f {new} {INNER_BIN} && rm -f {INNER_STATUS}"
    );
    match sh_in_distro(&swap, None, SHORT) {
        Ok(out) if out.ok() => {}
        other => {
            drop(lock);
            restart_task(task);
            return Err(match other {
                Ok(out) => step_failed("replacing the binary", &swap, &out),
                Err(e) => e,
            });
        }
    }
    println!("    {INNER_BIN} (the previous one is kept until the service is up)");

    println!("[3/4] starting the worker");
    let exe = install_exe_copy(&data);
    drop(lock);
    if !task {
        let _ = sh_in_distro(&format!("rm -f {INNER_BIN}.old"), None, SHORT);
        println!("    no logon task, so nothing was started. Run: shutup-and-run wsl serve");
        return Ok(ExitCode::SUCCESS);
    }
    let started = exe.and_then(|exe| {
        // Registered again, so a task an older install made runs this .exe.
        register_task(&exe)?;
        let wait = format!(
            "i=0; until [ -s {INNER_STATUS} ]; do i=$((i + 1)); \
             [ $i -ge {INSTALL_SERVICE_WAIT_SECS} ] && exit 1; sleep 1; done; cat {INNER_STATUS}"
        );
        let running = sh_in_distro(&wait, None, DISTRO_START)
            .ok()
            .filter(|out| out.ok())
            .and_then(|out| serde_json::from_str::<serde_json::Value>(out.text().trim()).ok())
            .and_then(|status| status["version"].as_str().map(str::to_string));
        if running.as_deref() == Some(version) {
            Ok(())
        } else {
            Err(err(format!(
                "the service did not start on {version} within {INSTALL_SERVICE_WAIT_SECS}s"
            )))
        }
    });
    if let Err(e) = started {
        let _ = run("schtasks.exe", &["/End", "/TN", TASK_NAME], None, SHORT);
        let back = format!(
            "{}; mv -f {INNER_BIN}.old {INNER_BIN}",
            stop_service_script(SERVICE_PROCESS)
        );
        let _ = sh_in_distro(&back, None, DISTRO_START);
        restart_task(true);
        return Err(err(format!(
            "{e}, so the previous binary was put back and started. See `shutup-and-run wsl logs`."
        )));
    }
    let _ = sh_in_distro(&format!("rm -f {INNER_BIN}.old"), None, SHORT);
    println!("    the service runs {version}");

    // Information only: the update is done, and a problem here (the poll
    // URL, a safety warning) is not one the old version would fix.
    println!("[4/4] doctor");
    let (checks, _) = doctor(DEFAULT_SMOKE_IMAGE, SERVICE_WAIT_SECS)?;
    let (text, _) = report(&checks);
    print!("{text}");
    println!();
    println!("updated to {version}. The config, the poll token and the job history were kept.");
    Ok(ExitCode::SUCCESS)
}

/// Start the logon task again after an update that stopped it and failed.
pub(super) fn restart_task(registered: bool) {
    if registered {
        let _ = run("schtasks.exe", &["/Run", "/TN", TASK_NAME], None, SHORT);
    }
}

/// What makes an install fail. The poll URL is someone else's server: one
/// that does not answer at this minute is reported, and the install, which
/// did everything it does on this PC, still ends with 0.
pub(crate) fn install_healthy(checks: &[Check]) -> bool {
    checks.iter().all(|c| c.ok || c.soft || c.name == "poll")
}

pub(crate) fn service_answers(checks: &[Check]) -> bool {
    checks.iter().any(|c| c.name == "service" && c.ok)
}

/// Take the supervisor's lock, waiting for whoever holds it to end. Halfway
/// through, `on_stuck` runs once: ending the task did not end the holder.
/// The caller keeps the file; dropping it lets a supervisor start again.
pub(crate) fn wait_for_lock(
    path: &Path,
    tries: u32,
    pause: Duration,
    mut on_stuck: impl FnMut(),
) -> Result<std::fs::File, String> {
    let mut last = String::new();
    for attempt in 0..tries.max(1) {
        match crate::lock::acquire(path) {
            Ok(file) => return Ok(file),
            Err(e) => last = e,
        }
        if attempt == tries / 2 {
            on_stuck();
        }
        std::thread::sleep(pause);
    }
    Err(last)
}

/// The command line of a worker's supervisor, `... wsl serve`, as a
/// PowerShell `-match` pattern.
pub(crate) const SUPERVISOR_PROCESS: &str = r"\swsl\s+serve";

/// The PowerShell that ends every `shutup-and-run.exe` whose command line
/// matches `pattern`, except `own_pid`, waits for each to go, and prints how
/// many it ended. `schtasks /End` is not enough: under `conhost --headless`
/// the process outlives its task, holding its .exe and its port. Another
/// user's process has no command line to read; `unreadable` says whether
/// those go too (a supervisor, as `taskkill` did) or stay (the monitor).
/// No double quote: it travels as one command-line argument.
pub(crate) fn end_processes_script(pattern: &str, unreadable: bool, own_pid: u32) -> String {
    let unreadable = if unreadable { "$true" } else { "$false" };
    let pattern = pattern.replace('\'', "''");
    format!(
        "$ErrorActionPreference = 'SilentlyContinue'; \
         $p = @(Get-CimInstance Win32_Process -Filter 'Name=''shutup-and-run.exe''' | \
         Where-Object {{ $_.ProcessId -ne {own_pid} -and \
         (($_.CommandLine -and $_.CommandLine -match '{pattern}') -or ({unreadable} -and -not $_.CommandLine)) }}); \
         foreach ($x in $p) {{ Stop-Process -Id $x.ProcessId -Force }}; \
         foreach ($x in $p) {{ Wait-Process -Id $x.ProcessId -Timeout 15 }}; \
         $p.Count"
    )
}

/// `end_processes_script`, run. How many it ended (0 when PowerShell did
/// not answer).
pub(crate) fn end_processes(pattern: &str, unreadable: bool) -> usize {
    let script = end_processes_script(pattern, unreadable, std::process::id());
    run(
        "powershell.exe",
        &["-NoProfile", "-NonInteractive", "-Command", &script],
        None,
        SHORT,
    )
    .ok()
    .and_then(|out| out.text().trim().parse().ok())
    .unwrap_or(0)
}

/// The logon task `install.ps1` makes for a Windows server.
#[cfg(not(unix))]
pub(super) const SERVER_TASK: &str = "shutup-and-run-server";
/// Its process, by its command line: not the monitor, nor internet sharing.
#[cfg(not(unix))]
pub(super) const SERVER_PROCESS: &str = r"\.exe[^ ]? +serve *$";

/// Ends a Windows server's process and runs its task again. The task ends
/// with the process it runs, and Windows ignores a second start of one that
/// has not ended yet: hence the second `/Run`.
#[cfg(not(unix))]
pub(crate) fn restart_server_task() -> Result<(), String> {
    let task = |verb: &str| run("schtasks.exe", &[verb, "/TN", SERVER_TASK], None, SHORT);
    if !task("/Query").is_ok_and(|out| out.ok()) {
        return Err(format!("there is no logon task {SERVER_TASK} to start"));
    }
    let _ = task("/End");
    if end_processes(SERVER_PROCESS, false) == 0 {
        // `/End` may have been enough.
        std::thread::sleep(Duration::from_secs(1));
    }
    let first = task("/Run").is_ok_and(|out| out.ok());
    std::thread::sleep(Duration::from_secs(3));
    let second = task("/Run").is_ok_and(|out| out.ok());
    match first || second {
        true => Ok(()),
        false => Err(format!("schtasks could not run {SERVER_TASK}")),
    }
}

/// A supervisor started by hand in a terminal, or one the ended task left
/// behind. Not the owner's monitor, nor internet sharing: they run the same
/// .exe and are not the worker's to end.
pub(super) fn kill_other_supervisors() {
    end_processes(SUPERVISOR_PROCESS, true);
}

/// The poll token a previous install left in the distribution, so a
/// re-install is still the machine the poll URL already knows. Never printed.
pub(super) fn existing_poll_token() -> Option<String> {
    let script =
        format!("[ -r {INNER_ENV} ] && . {INNER_ENV}; printf %s \"$SHUTUP_AND_RUN_POLL_TOKEN\"");
    let out = sh_in_distro(&script, None, SHORT).ok()?;
    let token = String::from_utf8_lossy(&out.stdout).trim().to_string();
    is_token(&token).then_some(token)
}

/// A file inside the distribution, when it is there and has text.
pub(super) fn inner_text(path: &str) -> Option<String> {
    let out = in_distro(&["cat", path], None, SHORT).ok()?;
    let text = String::from_utf8_lossy(&out.stdout).to_string();
    (out.ok() && !text.trim().is_empty()).then_some(text)
}

/// A copy of config.json beside the Windows-side data. The distribution can
/// be lost (a power cut, a full disk); this is what `wsl reset` and the next
/// install put back, so the machine keeps its poll URL and its poll token.
pub(super) fn save_host_backup(text: &str) {
    let _ = crate::status::write_atomic(&data_dir().join(HOST_BACKUP), text.as_bytes());
}

pub(super) fn host_backup() -> Option<JsonMap> {
    let text = std::fs::read_to_string(data_dir().join(HOST_BACKUP)).ok()?;
    crate::config::parse_json(&text).ok()
}

/// The language of the hints, from the host's copy of the config.
pub fn load_language() {
    if let Some(language) = host_backup().and_then(|map| {
        map.get("language")
            .and_then(|v| v.as_str().map(String::from))
    }) {
        crate::hints::set_language(&language);
    }
}

/// Copy the distribution's config.json to the Windows side, when it is valid.
pub(super) fn refresh_host_backup() -> Option<JsonMap> {
    let text = inner_text(INNER_CONFIG)?;
    let map = crate::config::parse_json(&text).ok()?;
    crate::config::Settings::from_json_map(&map).ok()?;
    save_host_backup(&text);
    Some(map)
}
