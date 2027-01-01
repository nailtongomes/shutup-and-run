//! The command: `monitor`, its start at the logon and its end.

use super::*;

pub fn usage() -> &'static str {
    "\
shutup-and-run monitor [serve] [--port N] [--background]
    a page on this PC, http://127.0.0.1:8789/, that watches your servers
    (resource_profile = server) through their API: slots, memory, disk,
    the running jobs, a button to cancel one, and a burst of jobs to push,
    from a request or a managed container of this PC. It talks to the
    servers you add on the page and, once a day, to github.com for the
    newest release (SHUTUP_AND_RUN_NO_RELEASE_CHECK=1: never). Ctrl+C stops it.

shutup-and-run monitor web [--listen ADDRESS:PORT] [--dir DIR] [--trust LIST]
shutup-and-run monitor web-credential [--dir DIR]
    the same page as a web panel behind your reverse proxy, with links that
    show a client the running jobs of one server (0.2.56; the image
    ghcr.io/nailtongomes/shutup-and-run-monitor). `monitor web --help`.

shutup-and-run monitor on
    Windows: start it now and at every logon (task shutup-and-run-monitor),
    with a shortcut on the desktop. Run it again after an update.

shutup-and-run monitor off
    Windows: stop it and remove the task and the shortcut. The list of
    servers stays in monitor.json for the next time.

The list is monitor.json in %LOCALAPPDATA%\\shutup-and-run (Windows) or
~/.config/shutup-and-run, mode 600, with the servers' tokens. The page
saves a snapshot of it (sealed with a password if you give one) and
restores it on another PC. What is in /docs of the page is the manual."
}

pub async fn cli(args: &[String]) -> ExitCode {
    let rest = args.get(1..).unwrap_or(&[]);
    let result = match args.first().map(String::as_str) {
        Some("-h" | "--help" | "help") => {
            println!("{}", usage());
            return ExitCode::SUCCESS;
        }
        None => serve_cli(&[]).await,
        Some("serve") => serve_cli(rest).await,
        Some("web") if rest.first().is_some_and(|a| a == "--help" || a == "-h") => {
            println!("{}", crate::webpanel::usage());
            return ExitCode::SUCCESS;
        }
        Some("web") => crate::webpanel::cli(rest, false).await,
        Some("web-credential") => crate::webpanel::cli(rest, true).await,
        Some("on") if rest.is_empty() => on(),
        Some("off") if rest.is_empty() => off(),
        Some(flag) if flag.starts_with("--") => serve_cli(args).await,
        _ => {
            eprintln!("{}", usage());
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("shutup-and-run monitor: {e}");
            for code in [FILE_INVALID, NOT_STARTED] {
                if e.starts_with(code) {
                    eprintln!("hint: {}", crate::hints::hint(code));
                }
            }
            ExitCode::from(1)
        }
    }
}

pub(super) async fn serve_cli(args: &[String]) -> Result<ExitCode, String> {
    let flags = crate::wsl::parse_flags(args, &["--port"], &["--background"]).map_err(|e| e.0)?;
    let port = match flags.get("--port") {
        None => PORT,
        Some(text) => text
            .parse::<u16>()
            .ok()
            .filter(|p| *p > 0)
            .ok_or("--port is a number from 1 to 65535")?,
    };
    serve(&dir(), port, flags.has("--background")).await
}

/// The monitor of `dir` for the web panel, and its log, echoed to the
/// terminal (in the image, `docker logs`).
pub(crate) fn open_for_web(dir: &Path) -> Result<(Arc<Monitor>, crate::wsl::Logger), String> {
    let log = crate::wsl::Logger::open(&dir.join(LOG_FILE), true).map_err(|e| e.0)?;
    let monitor =
        Monitor::open(dir, Some(log.clone())).map_err(|e| format!("{FILE_INVALID}: {e}"))?;
    Ok((monitor, log))
}

pub async fn serve(dir: &Path, port: u16, background: bool) -> Result<ExitCode, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let log = crate::wsl::Logger::open(&dir.join(LOG_FILE), !background).map_err(|e| e.0)?;
    let monitor =
        Monitor::open(dir, Some(log.clone())).map_err(|e| format!("{FILE_INVALID}: {e}"))?;
    let listen = SocketAddr::from(([127, 0, 0, 1], port));
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .map_err(|e| format!("{listen}: {e} (is a monitor already running?)"))?;
    let _ = monitor.own.set(listen);
    log.raw(&format!(
        "monitor: {} on http://{listen}/, {} servers, list in {}",
        env!("CARGO_PKG_VERSION"),
        monitor.book.lock().expect("book").servers.len(),
        dir.join(FILE).display()
    ));
    match serve_screen(monitor.clone()).await {
        Ok(port) => log.raw(&format!(
            "monitor: a job's screen on http://127.0.0.1:{port}/"
        )),
        Err(e) => log.raw(&format!(
            "monitor: the screen's listener did not start: {e}"
        )),
    }
    monitor.start(&log);
    axum::serve(
        listener,
        router(monitor).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .await
    .map_err(|e| e.to_string())?;
    Ok(ExitCode::SUCCESS)
}

/// The version of the monitor that answers on `port` of this PC, if one
/// does. HTTP/1.0, so the answer is the body as it is, never in chunks.
pub(super) fn running_version(port: u16) -> Option<String> {
    use std::io::{Read, Write};
    let address = SocketAddr::from(([127, 0, 0, 1], port));
    let mut stream = std::net::TcpStream::connect_timeout(&address, Duration::from_secs(2)).ok()?;
    stream.set_read_timeout(Some(Duration::from_secs(5))).ok()?;
    write!(
        stream,
        "GET /api/state HTTP/1.0\r\nHost: 127.0.0.1:{port}\r\n\r\n"
    )
    .ok()?;
    let mut answer = Vec::new();
    stream
        .take(MAX_ANSWER as u64)
        .read_to_end(&mut answer)
        .ok()?;
    let text = String::from_utf8_lossy(&answer);
    let (head, body) = text.split_once("\r\n\r\n")?;
    if !head.starts_with("HTTP/1.") || !head.contains(" 200 ") {
        return None;
    }
    serde_json::from_str::<Value>(body).ok()?["version"]
        .as_str()
        .map(str::to_string)
}

pub(super) fn on() -> Result<ExitCode, String> {
    if !cfg!(windows) {
        println!(
            "no logon task here: keep `shutup-and-run monitor serve` running (a terminal, or your desktop's autostart), then open http://127.0.0.1:{PORT}/"
        );
        return Ok(ExitCode::SUCCESS);
    }
    let dir = dir();
    std::fs::create_dir_all(&dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    // A running monitor holds its .exe and its port: ended first, so this
    // version replaces it. `schtasks /End` leaves it running.
    let _ = crate::wsl::remove_named_task(TASK_NAME);
    let ended = crate::wsl::end_processes(PROCESS, false);
    if ended > 0 {
        println!("ended the monitor that was running");
    }
    let exe = crate::wsl::install_exe_copy(&dir).map_err(|e| e.0)?;
    crate::wsl::register_named_task(&exe, TASK_NAME, "monitor serve --background")
        .map_err(|e| e.0)?;
    let ours = env!("CARGO_PKG_VERSION");
    let mut answered = None;
    for _ in 0..30 {
        answered = running_version(PORT);
        if answered.as_deref() == Some(ours) {
            break;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
    match answered {
        Some(version) if version == ours => {
            println!("monitor {ours} running; task {TASK_NAME} starts it at every logon")
        }
        Some(version) => {
            return Err(format!(
                "{NOT_STARTED}: version {version} still answers on 127.0.0.1:{PORT}, not {ours}"
            ))
        }
        None => {
            return Err(format!(
                "{NOT_STARTED}: nothing answers on 127.0.0.1:{PORT} 15 s after the start; its log is {}",
                dir.join(LOG_FILE).display()
            ))
        }
    }
    let shortcut = crate::wsl::desktop_dir().ok().and_then(|desktop| {
        let path = desktop.join(SHORTCUT_FILE);
        std::fs::write(
            &path,
            format!("[InternetShortcut]\r\nURL=http://127.0.0.1:{PORT}/\r\n"),
        )
        .ok()
        .map(|_| path)
    });
    println!("open http://127.0.0.1:{PORT}/");
    if let Some(path) = shortcut {
        println!("shortcut: {}", path.display());
    }
    Ok(ExitCode::SUCCESS)
}

pub(super) fn off() -> Result<ExitCode, String> {
    if !cfg!(windows) {
        println!("no logon task here: stop `shutup-and-run monitor serve` with Ctrl+C");
        return Ok(ExitCode::SUCCESS);
    }
    println!("{}", crate::wsl::remove_named_task(TASK_NAME));
    if crate::wsl::end_processes(PROCESS, false) > 0 {
        println!("ended the monitor that was running");
    }
    if let Ok(desktop) = crate::wsl::desktop_dir() {
        let _ = std::fs::remove_file(desktop.join(SHORTCUT_FILE));
    }
    println!(
        "the list of servers stays in {}",
        dir().join(FILE).display()
    );
    Ok(ExitCode::SUCCESS)
}
