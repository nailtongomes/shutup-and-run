use shutup_and_run::bollard_rt::{spawn_exit_watcher, BollardRuntime};
use shutup_and_run::cert::fingerprint_file;
use shutup_and_run::config::Settings;
use shutup_and_run::launcher::{spawn_maintenance, Launcher};
use shutup_and_run::native::ProcessRuntime;
use shutup_and_run::poll::spawn_poller;
use shutup_and_run::runtime::Runtime;
use shutup_and_run::store::Store;
use std::net::{IpAddr, SocketAddr};
use std::process::ExitCode;
use std::sync::Arc;
use std::time::{SystemTime, UNIX_EPOCH};
use tokio::net::TcpListener;

const HEADER_READ_TIMEOUT: std::time::Duration = std::time::Duration::from_secs(10);

#[tokio::main]
async fn main() -> ExitCode {
    let args: Vec<String> = std::env::args().skip(1).collect();
    let rest = args.get(1..).unwrap_or(&[]);
    // The language of the hints: `language` in config.json, when it is here.
    // On Windows the file is inside the distribution, and the supervisor
    // reads the copy it keeps on the host; a Windows server's is its own.
    let native = shutup_and_run::native::here();
    if cfg!(windows) && !native {
        shutup_and_run::wsl::load_language();
    } else if !matches!(args.first().map(String::as_str), None | Some("serve")) {
        shutup_and_run::hints::load_language();
    }
    // On Windows the config, the job history and the service are inside the
    // distribution, so these run there. `status` reads the host's copy. A
    // Windows server (0.2.51) has no distribution: they run here.
    if cfg!(windows) && !native {
        match args.first().map(String::as_str) {
            Some("managed") if rest.iter().any(|a| a == "--help" || a == "-h") => {
                println!("{}", shutup_and_run::managed::usage());
                return ExitCode::SUCCESS;
            }
            Some("config" | "bans" | "pause" | "resume" | "jobs" | "safety") => {
                return shutup_and_run::wsl::forward(&args)
            }
            // These need a file or a result to cross between Windows and
            // the distribution, so the supervisor carries it.
            Some("job" | "demo" | "certificate" | "managed") => {
                return shutup_and_run::wsl::forward_with_files(&args)
            }
            Some("doctor") => {
                let mut wsl = vec!["doctor".to_string()];
                wsl.extend_from_slice(rest);
                return shutup_and_run::wsl::cli(&wsl).await;
            }
            _ => {}
        }
    }
    // A phone lends only its internet connection: the worker needs Docker.
    if shutup_and_run::android::PHONE
        && !matches!(
            args.first().map(String::as_str),
            Some(
                "-h" | "--help"
                    | "version"
                    | "--version"
                    | "-V"
                    | "internet"
                    | "fit"
                    | "status"
                    | "relay"
                    | "upgrade"
            )
        )
    {
        let command = args.first().map_or("serve", String::as_str);
        eprintln!(
            "shutup-and-run {command}: not on Android: the worker runs containers, which need Docker\nhint: {}",
            shutup_and_run::hints::hint(shutup_and_run::android::NO_CONTAINERS)
        );
        return ExitCode::from(1);
    }
    match args.first().map(String::as_str) {
        Some("-h") | Some("--help") => {
            usage();
            ExitCode::SUCCESS
        }
        Some("version" | "--version" | "-V") => shutup_and_run::devx::version_cli(rest),
        Some("config") if rest.first().map(String::as_str) == Some("check") => {
            shutup_and_run::devx::config_check_cli(&rest[1..]).await
        }
        Some("job") => shutup_and_run::devx::job_cli(rest),
        Some("demo") => shutup_and_run::devx::demo_cli(rest).await,
        Some("certificate") => shutup_and_run::devx::certificate_cli(rest),
        Some("bans") => bans_cli(rest),
        Some("config") => shutup_and_run::cli::config_cli(rest),
        Some("status") => shutup_and_run::cli::status_cli(rest),
        Some("jobs") => shutup_and_run::jobs::jobs_cli(rest),
        Some("managed") => shutup_and_run::managed::managed_cli(rest),
        Some("doctor") => shutup_and_run::cli::doctor_cli(rest).await,
        Some("diagnostics") => shutup_and_run::diagnostics::cli(rest).await,
        Some("safety") => shutup_and_run::cli::safety_cli(rest),
        Some("pause") => shutup_and_run::cli::pause_cli(true, rest),
        Some("resume") => shutup_and_run::cli::pause_cli(false, rest),
        Some("wsl") => shutup_and_run::wsl::cli(rest).await,
        Some("internet") => shutup_and_run::internet::cli(rest).await,
        Some("monitor") => shutup_and_run::monitor::cli(rest).await,
        Some("fit") => shutup_and_run::fit::cli(rest),
        Some("relay") => shutup_and_run::relay::cli(rest).await,
        Some("upgrade") => shutup_and_run::upgrade::cli(rest),
        None | Some("serve") => {
            let code = serve().await;
            if shutup_and_run::status::restart_wanted() {
                restart();
            }
            code
        }
        _ => {
            usage();
            ExitCode::from(2)
        }
    }
}

fn usage() {
    eprintln!(
        "\
shutup-and-run serve
    listen for jobs (the default when no subcommand is given)

shutup-and-run config show|get|set|unset|validate|apply|reset|keys
shutup-and-run status
shutup-and-run doctor [--report]
shutup-and-run pause [--for 2h|day | --until 08:00] | resume
shutup-and-run jobs [--limit N]
    for an agent or a script: no questions, --json, stable exit codes.
    `shutup-and-run config --help` documents all of them.

shutup-and-run managed [list|mode|apply|show|secret|enable|disable|start|stop|remove]
    containers this machine starts by itself, once, on an interval or always,
    with no poll URL and no push. `shutup-and-run managed --help`.

shutup-and-run safety [status|authorize|revoke]
    is it safe for this computer's owner to start a job, and the owner's
    authorization when it is a risk: a person at the machine, or
    `safety authorize --owner-consent` when the contract gives it.

shutup-and-run upgrade [--check]
    update this machine to the newest release (sudo): what the install
    line does as an update, keeping what the machine is.
    `shutup-and-run upgrade --help`.

shutup-and-run version
shutup-and-run config check
shutup-and-run job validate FILE
shutup-and-run demo [sign]
shutup-and-run certificate status|validate|set|disable
    first run, and for an agent: the build, a preflight that changes nothing,
    a dry run of a task, a self-contained demo, and the optional certificate
    passthrough. `shutup-and-run demo --help` documents all of them.

shutup-and-run bans
    list IPs banned for authentication failures

shutup-and-run bans lift <ip>
    remove a ban and its failure count

shutup-and-run fit [--json]
    what this PC can lend before anything is installed: containers and its
    internet connection, or only its internet connection, and why.

shutup-and-run internet on --relay HOST:PORT | pause | resume | off | status | credentials
    lend this PC's internet connection to the operator's containers, with
    no WSL and no Docker, alone or beside the worker.
    `shutup-and-run internet --help`.

shutup-and-run monitor [on|off|web]
    a page on this PC, http://127.0.0.1:8789/, that watches your servers
    (resource_profile = server): slots, memory, disk, the running jobs,
    a button to cancel one, and a burst to push; `web` serves it behind your
    reverse proxy, with read-only links for clients. `shutup-and-run monitor --help`.

shutup-and-run relay [--agents ADDR] [--proxy ADDR] [--open PORT=ID:SECRET]
    the operator's side of `internet on`: an HTTP proxy that goes out
    through the PCs. `shutup-and-run relay --help`.

shutup-and-run wsl <doctor|install|reset|serve|start|stop|logs|uninstall>
    Windows 11: run the service inside a WSL2 distribution of its own.
    `shutup-and-run wsl --help` lists the options."
    );
}

fn bans_cli(args: &[String]) -> ExitCode {
    let history_path = match Settings::history_path() {
        Ok(path) => path,
        Err(err) => {
            eprintln!("shutup-and-run: {err}");
            return ExitCode::from(1);
        }
    };
    if !history_path.exists() {
        eprintln!(
            "shutup-and-run: {} does not exist. Run as root, with the same SHUTUP_AND_RUN_CONFIG as the service.",
            history_path.display()
        );
        return ExitCode::from(1);
    }
    let store = match Store::open(&history_path) {
        Ok(store) => store,
        Err(err) => {
            eprintln!("shutup-and-run: {err}");
            return ExitCode::from(1);
        }
    };
    let now = SystemTime::now()
        .duration_since(UNIX_EPOCH)
        .map(|d| d.as_secs() as i64)
        .unwrap_or(0);
    match args.first().map(String::as_str) {
        None | Some("list") => match store.list_bans(now) {
            Ok(bans) if bans.is_empty() => {
                println!("no bans");
                ExitCode::SUCCESS
            }
            Ok(bans) => {
                for ban in bans {
                    let left = ban.banned_until.saturating_sub(now);
                    println!("{}\tuntil {}\t{left}s left", ban.ip, ban.banned_until);
                }
                ExitCode::SUCCESS
            }
            Err(err) => {
                eprintln!("shutup-and-run: {err}");
                ExitCode::from(1)
            }
        },
        Some("lift") => {
            let Some(ip) = args.get(1) else {
                usage();
                return ExitCode::from(2);
            };
            if ip.parse::<IpAddr>().is_err() {
                eprintln!("shutup-and-run: {ip} is not an IP address");
                return ExitCode::from(2);
            }
            match store.lift_ban(ip) {
                Ok(true) => {
                    println!("lifted {ip}");
                    ExitCode::SUCCESS
                }
                Ok(false) => {
                    println!("no ban for {ip}");
                    ExitCode::SUCCESS
                }
                Err(err) => {
                    eprintln!("shutup-and-run: {err}");
                    ExitCode::from(1)
                }
            }
        }
        _ => {
            usage();
            ExitCode::from(2)
        }
    }
}

async fn serve() -> ExitCode {
    tracing_subscriber::fmt()
        .with_env_filter(
            tracing_subscriber::EnvFilter::try_from_default_env()
                .unwrap_or_else(|_| tracing_subscriber::EnvFilter::new("info")),
        )
        .init();

    let mut settings = match Settings::load() {
        Ok(settings) => settings,
        Err(err) => {
            eprintln!("shutup-and-run: {err}");
            return ExitCode::from(1);
        }
    };
    if !settings.http_plain && (settings.tls_cert.is_none() || settings.tls_key.is_none()) {
        eprintln!("shutup-and-run: set tls_cert and tls_key, or set http = true for plaintext on localhost");
        return ExitCode::from(1);
    }
    if settings.http_plain && settings.listen.ip().is_unspecified() {
        tracing::warn!("plain HTTP on every interface; the token travels in clear text");
    }

    // Before anything touches Docker or polls: a second start on the same
    // history file must not reconcile, poll, or take a slot.
    let _lock = match shutup_and_run::lock::acquire(&settings.history_path.with_extension("lock")) {
        Ok(lock) => lock,
        Err(err) => {
            eprintln!("shutup-and-run: {err}");
            return ExitCode::from(1);
        }
    };

    // A Windows server's jobs are scripts in Job Objects (0.2.51); every
    // other worker's are Docker containers.
    let (runtime, docker, scripts): (Arc<dyn Runtime>, _, _) = if settings.scripts {
        let runs = settings
            .history_path
            .parent()
            .unwrap_or(std::path::Path::new("."))
            .join("runs");
        match ProcessRuntime::new(settings.scripts_dir.clone(), runs, settings.python.clone()) {
            Ok(runtime) => {
                let runtime = Arc::new(runtime.with_local(settings.local_scripts.clone()));
                (runtime.clone() as Arc<dyn Runtime>, None, Some(runtime))
            }
            Err(err) => {
                eprintln!("shutup-and-run: {err}");
                return ExitCode::from(1);
            }
        }
    } else {
        let docker = match shutup_and_run::bollard_rt::connect_docker() {
            Ok(docker) => docker,
            Err(err) => {
                eprintln!("shutup-and-run: {err}");
                return ExitCode::from(1);
            }
        };
        if let Err(err) = docker.ping().await {
            eprintln!("shutup-and-run: docker did not answer: {err}");
            return ExitCode::from(1);
        }
        let runtime = Arc::new(BollardRuntime::new(
            docker.clone(),
            settings.docker_config.clone(),
        ));
        (runtime as Arc<dyn Runtime>, Some(docker), None)
    };
    match runtime.cleanup_created().await {
        Ok(0) => {}
        Ok(removed) => tracing::warn!(removed, "removed our containers left in created"),
        Err(err) => tracing::warn!(error = %err, "cleanup of created containers"),
    }

    tracing::info!(
        limits = %shutup_and_run::status::Limits::of(&settings).line(),
        "resource limits"
    );
    let listen = settings.listen;
    let http_plain = settings.http_plain;
    let tls_cert = settings.tls_cert.clone();
    let tls_key = settings.tls_key.clone();
    if settings.server {
        // On by default (0.4.9): who may push to a server may size it. A
        // number here is the most slots the panel may set, and 0 turns it off.
        settings.remote_max_slots = match std::env::var_os("SHUTUP_AND_RUN_REMOTE_MAX_SLOTS") {
            None => Some(256),
            Some(raw) => {
                let asked = raw.to_str().and_then(|value| value.parse::<usize>().ok());
                let ceiling = asked.filter(|value| (settings.max_slots..=256).contains(value));
                if ceiling.is_none() && asked != Some(0) {
                    tracing::warn!("remote capacity adjustment disabled: invalid SHUTUP_AND_RUN_REMOTE_MAX_SLOTS");
                }
                ceiling
            }
        };
    }
    let slots = settings.max_slots;
    let launcher = match Launcher::new(settings, runtime) {
        Ok(launcher) => launcher,
        Err(err) => {
            eprintln!("shutup-and-run: job history: {err}");
            return ExitCode::from(1);
        }
    };
    // Where a person at the machine can pause the worker, a pause does not
    // outlive a restart: one forgotten before a reboot or a re-install would
    // leave the machine lending nothing. A pause for a while keeps its end,
    // which cannot be forgotten. A server without the page keeps its drain
    // flag, as `POST /v1/drain` documents.
    if launcher.settings().status_page
        && launcher.draining().unwrap_or(false)
        && launcher.paused_until().is_none()
    {
        let _ = launcher.set_draining(false);
        tracing::info!("resumed: a pause does not outlive a restart where the local page is on");
    }
    if let Some(warning) = &launcher.settings().config_warning {
        tracing::warn!("{warning}");
    }
    // On Windows the supervisor writes the PC's idle time to stdin.
    if launcher.settings().worker_os == "windows" && !launcher.settings().scripts {
        shutup_and_run::host::spawn_reader();
    }
    launcher.reconcile().await;
    let pending = launcher.clone();
    let status_file = shutup_and_run::status::spawn(launcher.clone());
    if let Some(docker) = docker {
        spawn_exit_watcher(docker, launcher.clone());
    }
    if let Some(scripts) = scripts {
        shutup_and_run::native::spawn_exit_watcher(scripts, launcher.clone());
    }
    if launcher.settings().scripts {
        let s = launcher.settings();
        launcher.also_clean(shutup_and_run::temp::Places::of_this_user(&[
            &s.history_path,
            &s.scripts_dir,
            &shutup_and_run::native::data_dir(),
        ]));
    }
    if launcher.settings().server {
        let updated = launcher.clone();
        tokio::task::spawn_blocking(move || {
            if let Some(why) = shutup_and_run::upgrade::failed_since() {
                tracing::warn!(
                    "the update did not complete, and this is the release before it: {why}"
                );
                updated.release_upgrade(&why);
            }
        });
    }
    shutup_and_run::alive::guard(|text| tracing::error!("{text}"));
    spawn_maintenance(launcher.clone());
    spawn_poller(launcher.clone());
    shutup_and_run::managed::spawn(launcher.clone());

    // No public address of its own: the relay's, for the monitor (0.2.50).
    shutup_and_run::reach::start(&launcher);
    // A job's screen on the page's links: its own listener, its own origin.
    if launcher.settings().status_page {
        match shutup_and_run::screen::serve_local(launcher.clone()).await {
            Ok(port) => tracing::info!(port, "the screen's listener is up on 127.0.0.1"),
            Err(err) => tracing::warn!(error = %err, "the screen's listener did not start"),
        }
    }
    let app =
        shutup_and_run::api::router(launcher).into_make_service_with_connect_info::<SocketAddr>();
    if http_plain {
        let listener = match TcpListener::bind(listen).await {
            Ok(listener) => listener,
            Err(err) => {
                status_file
                    .finish(
                        &pending,
                        shutup_and_run::status::End::Failed(err.to_string()),
                    )
                    .await;
                eprintln!("shutup-and-run: could not listen on {listen}: {err}");
                return ExitCode::from(1);
            }
        };
        tracing::info!(%listen, max_slots = slots, "shutup-and-run is up (http)");
        if let Err(err) = axum::serve(listener, app)
            .with_graceful_shutdown(shutdown_signal())
            .await
        {
            status_file
                .finish(
                    &pending,
                    shutup_and_run::status::End::Failed(err.to_string()),
                )
                .await;
            eprintln!("shutup-and-run: {err}");
            return ExitCode::from(1);
        }
        finish_starts(&pending).await;
        status_file
            .finish(&pending, shutup_and_run::status::End::Stopped)
            .await;
        return ExitCode::SUCCESS;
    }

    let cert = tls_cert.unwrap();
    let key = tls_key.unwrap();
    match fingerprint_file(&cert) {
        Ok(fingerprint) => tracing::info!(%fingerprint, "tls certificate sha256"),
        Err(err) => tracing::warn!(error = %err, "could not fingerprint the certificate"),
    }
    let config = match axum_server::tls_rustls::RustlsConfig::from_pem_file(&cert, &key).await {
        Ok(config) => config,
        Err(err) => {
            status_file
                .finish(
                    &pending,
                    shutup_and_run::status::End::Failed(err.to_string()),
                )
                .await;
            eprintln!("shutup-and-run: tls: {err}");
            return ExitCode::from(1);
        }
    };
    let handle = axum_server::Handle::new();
    let shutdown = handle.clone();
    tokio::spawn(async move {
        shutdown_signal().await;
        shutdown.graceful_shutdown(None);
    });
    tracing::info!(%listen, max_slots = slots, "shutup-and-run is up (https)");
    // HTTP/1.1, with a deadline for the first request and for the headers
    // of every later one. axum-server leaves both off. A client that finished
    // the TLS handshake and then said nothing kept its descriptor for as long
    // as it liked, and about a thousand of those stopped the process from
    // reaching Docker. HTTP/2 is out because an idle HTTP/2 connection has no
    // such deadline: ALPN offers only http/1.1, and a client that speaks it
    // anyway, by prior knowledge, may open no stream, so no request is ever
    // dispatched and the first request's deadline closes it. Not
    // `http1_only()`: with it axum-server serves without upgrades, and a
    // job's screen is a WebSocket (0.2.49). The handshake itself already
    // times out after 10 seconds.
    let mut tls = (*config.get_inner()).clone();
    tls.alpn_protocols = vec![b"http/1.1".to_vec()];
    let config = axum_server::tls_rustls::RustlsConfig::from_config(Arc::new(tls));
    let mut server =
        axum_server::bind_rustls(listen, config).first_request_timeout(HEADER_READ_TIMEOUT);
    server
        .http_builder()
        .http1()
        .header_read_timeout(HEADER_READ_TIMEOUT);
    server.http_builder().http2().max_concurrent_streams(0);
    if let Err(err) = server.handle(handle).serve(app).await {
        status_file
            .finish(
                &pending,
                shutup_and_run::status::End::Failed(err.to_string()),
            )
            .await;
        eprintln!("shutup-and-run: {err}");
        return ExitCode::from(1);
    }
    finish_starts(&pending).await;
    status_file
        .finish(&pending, shutup_and_run::status::End::Stopped)
        .await;
    ExitCode::SUCCESS
}

/// A job answered with 202 may still be pulling its image. Give those up to
/// 30 seconds to become containers, which then outlive this process.
async fn finish_starts(launcher: &Launcher) {
    let wait = std::time::Duration::from_secs(30);
    if tokio::time::timeout(wait, launcher.settled())
        .await
        .is_err()
    {
        tracing::warn!("stopping with a job still pulling its image; it will be recorded as ended");
    }
}

async fn shutdown_signal() {
    let ctrl_c = tokio::signal::ctrl_c();
    #[cfg(unix)]
    {
        let mut term =
            match tokio::signal::unix::signal(tokio::signal::unix::SignalKind::terminate()) {
                Ok(signal) => signal,
                Err(err) => {
                    tracing::warn!(error = %err, "could not install the SIGTERM handler");
                    let _ = ctrl_c.await;
                    return;
                }
            };
        // SIGHUP, or a save on the local page: stop the same way, then start
        // again on the config file as it is now.
        let mut hup = tokio::signal::unix::signal(tokio::signal::unix::SignalKind::hangup()).ok();
        let hang_up = async {
            match hup.as_mut() {
                Some(hup) => {
                    hup.recv().await;
                }
                None => std::future::pending().await,
            }
        };
        tokio::select! {
            _ = ctrl_c => {}
            _ = term.recv() => {}
            _ = hang_up => shutup_and_run::status::request_restart(),
            _ = shutup_and_run::status::restart_requested() => {}
        }
    }
    #[cfg(not(unix))]
    {
        let _ = ctrl_c.await;
    }
    if shutup_and_run::status::restart_wanted() {
        tracing::info!("restarting on the config file; running containers are left alone");
        return;
    }
    tracing::info!("stopping; running containers are left alone");
}

/// Become a new process of the same program, with the same arguments. The pid
/// is kept, so systemd and the Windows supervisor see nothing, and the lock
/// and the listener are closed by the exec.
fn restart() {
    #[cfg(unix)]
    {
        use std::os::unix::process::CommandExt;
        let mut args = std::env::args_os();
        // argv[0] as it was started. /proc/self/exe names a deleted file
        // after the binary was replaced by an upgrade.
        let program = args
            .next()
            .map(std::path::PathBuf::from)
            .filter(|p| p.is_absolute())
            .or_else(|| std::env::current_exe().ok());
        if let Some(program) = program {
            let err = std::process::Command::new(program).args(args).exec();
            eprintln!("shutup-and-run: could not restart: {err}");
            std::process::exit(1);
        }
    }
}
