//! The command.

use super::*;

pub fn usage() -> &'static str {
    "\
shutup-and-run monitor web [--listen ADDRESS:PORT] [--dir DIR] [--trust LIST]
                           [--screen-url https://NAME] [--screen-listen ADDRESS:PORT]
    the monitor as a web panel, behind your reverse proxy (it speaks plain
    HTTP; TLS is the proxy's). The administrator signs in with the
    credential below; a client opens a link made on /web and sees the
    running jobs of one server, with what the link allows: logs, watching
    a screen, controlling it, cancelling. Every visit is kept 30 days in
    DIR/web-access.jsonl. --listen is 127.0.0.1:8789 unless given; --dir is
    the folder of monitor.json; --trust is who may set X-Forwarded-For:
    `private` (loopback and private networks, the default), `none`, or
    addresses and networks, comma-separated. --screen-url is the second
    name of your proxy for jobs' screens, never the panel's; its proxy goes
    to --screen-listen (127.0.0.1:8790 unless given). Without it, no screen.

shutup-and-run monitor web-credential [--dir DIR]
    a new administrator's credential, printed once here. Only its hash is
    kept; every open session ends."
}

pub async fn cli(args: &[String], credential: bool) -> Result<ExitCode, String> {
    let flags = crate::wsl::parse_flags(
        args,
        &[
            "--listen",
            "--dir",
            "--trust",
            "--screen-url",
            "--screen-listen",
        ],
        &[],
    )
    .map_err(|e| e.0)?;
    let dir = flags.get("--dir").map_or_else(monitor::dir, PathBuf::from);
    if credential {
        if ["--listen", "--trust", "--screen-url", "--screen-listen"]
            .iter()
            .any(|f| flags.get(f).is_some())
        {
            return Err("web-credential takes --dir only".to_string());
        }
        let value = new_credential(&dir)?;
        println!("{value}");
        eprintln!(
            "the administrator's credential of the web panel in {}: shown this once, only its hash is kept; every open session ended. It stays the same when the panel is updated: keep it in your password manager and run this again only to change it",
            dir.display()
        );
        return Ok(ExitCode::SUCCESS);
    }
    let listen: SocketAddr = flags
        .get("--listen")
        .unwrap_or(LISTEN)
        .parse()
        .map_err(|_| "--listen is ADDRESS:PORT, such as 0.0.0.0:8789".to_string())?;
    let trusted = parse_trust(flags.get("--trust").unwrap_or("private"))?;
    let screen = parse_screen_url(flags.get("--screen-url").unwrap_or(""))?;
    let screen_listen: SocketAddr = flags
        .get("--screen-listen")
        .unwrap_or(SCREEN_LISTEN)
        .parse()
        .map_err(|_| "--screen-listen is ADDRESS:PORT, such as 0.0.0.0:8790".to_string())?;
    if screen.is_some() && screen_listen.port() == listen.port() {
        return Err("--screen-listen needs a port of its own, not --listen's".to_string());
    }
    serve(
        &dir,
        listen,
        trusted,
        screen.map(|name| (name, screen_listen)),
    )
    .await
}

pub async fn serve(
    dir: &Path,
    listen: SocketAddr,
    trusted: Vec<(IpAddr, u8)>,
    screen: Option<(ScreenName, SocketAddr)>,
) -> Result<ExitCode, String> {
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    #[cfg(unix)]
    {
        use std::os::unix::fs::PermissionsExt;
        let _ = std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700));
    }
    let (monitor, log) = monitor::open_for_web(dir)?;
    let (screen, screen_listen) = match screen {
        Some((name, listen)) => (Some(name), Some(listen)),
        None => (None, None),
    };
    let web = Web::open(monitor.clone(), dir, trusted, screen)?;
    let listener = tokio::net::TcpListener::bind(listen)
        .await
        .map_err(|e| format!("{listen}: {e}"))?;
    let _ = monitor.own.set(listen);
    log.raw(&format!(
        "monitor web: {} on http://{listen}/, {} servers, {} client links, data in {}",
        env!("CARGO_PKG_VERSION"),
        monitor.server_names().len(),
        web.shares.lock().expect("shares").len(),
        dir.display()
    ));
    log.raw(&trust_line(&web.trusted));
    match (screen_listen, &web.screens) {
        (Some(address), Some(screens)) => {
            let listener = tokio::net::TcpListener::bind(address)
                .await
                .map_err(|e| format!("{address}: {e}"))?;
            log.raw(&format!(
                "monitor web: jobs' screens for {} on http://{address}/",
                screens.name.origin
            ));
            let app =
                screen_router(web.clone()).into_make_service_with_connect_info::<SocketAddr>();
            tokio::spawn(async move {
                if let Err(e) = axum::serve(listener, app).await {
                    tracing::warn!("web panel: the screens' listener stopped: {e}");
                }
            });
        }
        _ => {
            log.raw("monitor web: no name for jobs' screens (--screen-url): no screen on the panel")
        }
    }
    if read_admin(dir).is_none() {
        log.raw("monitor web: no administrator's credential yet: run `shutup-and-run monitor web-credential` (in the image: docker compose exec monitor /shutup-and-run monitor web-credential --dir /data)");
    }
    let pruner = web.clone();
    crate::alive::keep("access log", move || {
        let web = pruner.clone();
        async move {
            loop {
                web.prune_access(crate::status::now_unix());
                tokio::time::sleep(Duration::from_secs(3600)).await;
            }
        }
    });
    let saver = web.clone();
    crate::alive::keep("signs of life", move || {
        let web = saver.clone();
        async move {
            loop {
                tokio::time::sleep(Duration::from_secs(crate::beats::SAVE_SECS as u64)).await;
                web.keep_beats(crate::status::now_unix(), false);
            }
        }
    });
    let sweeper = web.clone();
    crate::alive::keep("links", move || {
        let web = sweeper.clone();
        async move {
            loop {
                tokio::time::sleep(Duration::from_secs(monitor::POLL_SECS)).await;
                let now = crate::status::now_unix();
                web.sweep_watches(now);
                web.prints.sweep(now);
                web.sweep_downloads(now).await;
                web.sweep_got(now);
            }
        }
    });
    let alerting = web.clone();
    crate::alive::keep("notices", move || {
        let web = alerting.clone();
        async move {
            loop {
                tokio::time::sleep(Duration::from_secs(monitor::POLL_SECS)).await;
                let now = crate::status::now_unix();
                web.apps.visits.keep(&web.dir, now, false);
                web.look_for_alerts(now).await;
            }
        }
    });
    let last = web.clone();
    monitor.start(&log);
    let served = axum::serve(
        listener,
        router(web).into_make_service_with_connect_info::<SocketAddr>(),
    )
    .with_graceful_shutdown(async {
        let _ = tokio::signal::ctrl_c().await;
    })
    .await
    .map_err(|e| e.to_string());
    last.keep_beats(crate::status::now_unix(), true);
    (last.apps.visits).keep(&last.dir, crate::status::now_unix(), true);
    served?;
    Ok(ExitCode::SUCCESS)
}
