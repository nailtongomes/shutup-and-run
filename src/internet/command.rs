//! The command: `internet on`, `off`, `status` and the rest.

use super::*;

pub fn usage() -> &'static str {
    "\
shutup-and-run internet on [--relay HOST:PORT [--tls [--pin SHA256]] | --discover URL | --join sars://...]
        [--login ID:PASSWORD | --id NAME] [--token TOKEN] [--hours \"mon-fri 19-07\"]
        [--max-day 5g] [--metered] [--lend-on-presenting] [--mobile-data] [--at-boot]
        [--wait SECONDS] [--json]
    lend this PC's internet connection to the operator's containers, through
    the relay the operator runs. No WSL, no Docker; a worker on this PC may
    run beside it. It starts now and at every logon (Windows: task
    shutup-and-run-internet; Linux: a systemd unit; Android, in Termux: a
    Termux:Boot script and termux-wake-lock). Turning it on here is
    the PC owner's consent. New connections wait while the worker or this
    mode is paused, outside --hours, on a battery under 60%, while the person
    presents (unless --lend-on-presenting, for a machine no one sits at),
    on a metered network unless --metered, and once the day's bytes
    reach --max-day, and on a phone while it is off Wi-Fi unless
    --mobile-data. One already open is never cut. --login takes the id and
    the password the operator chose (else they are made here). --token is
    what the operator's relay asks of every PC, when it asks. --discover
    asks the operator's URL (the poll URL serves) for the relay, the token
    and the login, once, with SHUTUP_AND_RUN_POLL_TOKEN as its bearer when
    set; a flag given wins. --join takes the relay, the login and the token
    in one line, sars://ID:PASSWORD@HOST:PORT?token=TOKEN, as the owner's
    monitor writes it (sars:// is TLS, sar:// plain TCP). --tls: the relay
    speaks TLS, its certificate checked against the authorities Mozilla
    trusts, or, with --pin, its SHA-256 (a self-signed one); never plain
    TCP instead. --at-boot (Windows, as an administrator): start at
    boot as SYSTEM, with no one logged on, for a machine that only lends
    (a virtual machine). With no relay given, the one already set: the
    id, the password, the token and TLS are kept, and the conditions are
    the ones given now (`internet on --lend-on-presenting`). --wait returns
    once connected, or exits 1 with the reason.
shutup-and-run internet pause [--for 1h] | resume
    new connections wait (30m, 2h, 1d, day; 1h when not given), or stop
    waiting. The page has the same buttons.
shutup-and-run internet off [--forget]
    stop, and remove the task or unit. --forget also deletes the id and the
    password, so the next `on` makes new ones.
shutup-and-run internet status [--json]
    on or off, connected or why not, bytes carried. Exit 1 when it is on and
    not working.
shutup-and-run internet credentials [--json | --env]
    the proxy address with its password, for the operator. --env prints it
    as HTTPS_PROXY and HTTP_PROXY, for a task's env.
shutup-and-run internet serve [--background]
    the process itself, which the task or the unit runs. Its page is
    http://127.0.0.1:8788/.
docs/INTERNET.md has the relay, the risks and a test."
}

pub async fn cli(args: &[String]) -> ExitCode {
    let (sub, rest) = match args.split_first() {
        Some((sub, rest)) => (sub.as_str(), rest),
        None => {
            eprintln!("{}", usage());
            return ExitCode::from(2);
        }
    };
    let dir = dir();
    let result = match sub {
        "on" => on_cli(&dir, rest).await,
        "off" => off_cli(&dir, rest),
        "pause" => pause_cli(&dir, true, rest),
        "resume" => pause_cli(&dir, false, rest),
        "status" => status_cli(&dir, rest),
        "credentials" => credentials_cli(&dir, rest),
        "serve" => match crate::wsl::parse_flags(rest, &[], &["--background"]) {
            Ok(flags) => serve(&dir, flags.has("--background")).await,
            Err(e) => Err(e.0),
        },
        "-h" | "--help" | "help" => {
            println!("{}", usage());
            return ExitCode::SUCCESS;
        }
        _ => {
            eprintln!("{}", usage());
            return ExitCode::from(2);
        }
    };
    match result {
        Ok(code) => code,
        Err(e) => {
            eprintln!("shutup-and-run internet: {e}");
            eprintln!("hint: {}", crate::hints::hint("FAILED"));
            ExitCode::from(1)
        }
    }
}

pub(super) fn print(json_out: bool, value: Value, text: String) {
    if json_out {
        println!("{value}");
    } else {
        println!("{text}");
    }
}

/// What the operator's URL answers `internet on --discover`: where its
/// relay is, and what this PC sends it.
#[derive(Debug, PartialEq, Eq)]
pub(crate) struct Discovered {
    pub relay: String,
    pub token: Option<String>,
    pub login: Option<(String, String)>,
    /// The relay speaks TLS.
    pub tls: bool,
    /// The SHA-256 of its certificate, for a self-signed one.
    pub pin: Option<String>,
}

/// A pin as `--pin`, a discovery answer or an invitation gives it: 64 hex
/// digits, with or without colons. Only with TLS.
pub(super) fn parse_pin(text: &str, tls: bool) -> Result<String, String> {
    if !tls {
        return Err("a pin is for a relay of TLS (sars://, --tls)".to_string());
    }
    crate::monitor::normalize_fingerprint(text)
        .ok_or_else(|| "a pin is the SHA-256 of the relay's certificate, 64 hex digits".to_string())
}

/// The body of `internet on --discover`: who asks and that it lends its
/// internet connection. `"lend": "internet"` is what tells it from a poll.
pub(crate) fn discovery_body() -> Value {
    json!({
        "worker": pc_name(),
        "os": if cfg!(windows) {
            "windows"
        } else if crate::android::PHONE {
            "android"
        } else {
            "linux"
        },
        "arch": std::env::consts::ARCH,
        "version": env!("CARGO_PKG_VERSION"),
        "lend": "internet",
    })
}

/// The answer, checked as `on` checks its flags. A message never repeats
/// the token or the password.
pub(crate) fn parse_discovery(bytes: &[u8]) -> Result<Discovered, String> {
    let value: Value =
        serde_json::from_slice(bytes).map_err(|_| "the answer is not JSON".to_string())?;
    let field = |name: &str| value.get(name).and_then(Value::as_str);
    let relay = field("relay").ok_or("the answer has no \"relay\"")?;
    if !valid_target(relay) {
        return Err("\"relay\" is not HOST:PORT".to_string());
    }
    let token = match field("token") {
        Some(token) if valid_word(token, 8..=256) => Some(token.to_string()),
        Some(_) => return Err("\"token\": 8 to 256 letters, digits, '-', '_' or '.'".to_string()),
        None => None,
    };
    let login = match field("login") {
        Some(login) => Some(parse_login(login).map_err(|_| {
            "\"login\": ID:PASSWORD, the id 1 to 64 and the password 16 to 128 letters, digits, '-', '_' or '.'".to_string()
        })?),
        None => None,
    };
    let tls = match value.get("tls") {
        None => false,
        Some(tls) => tls.as_bool().ok_or("\"tls\": true or false")?,
    };
    let pin = match field("pin") {
        Some(pin) => Some(parse_pin(pin, tls).map_err(|e| format!("\"pin\": {e}"))?),
        None => None,
    };
    Ok(Discovered {
        relay: relay.to_string(),
        token,
        login,
        tls,
        pin,
    })
}

/// `internet on --discover URL`: one POST to the operator's URL (the poll
/// URL serves), with SHUTUP_AND_RUN_POLL_TOKEN as the bearer when it is set.
/// The person turned it on here; the answer only says where to.
pub(super) async fn discover(url: &str) -> Result<Discovered, String> {
    let shown = crate::config::mask_query(url);
    if !(url.starts_with("https://") || url.starts_with("http://")) {
        return Err(format!("--discover {shown}: an http:// or https:// URL"));
    }
    let client = crate::poll::client()?;
    let mut request = client.post(url).json(&discovery_body());
    if let Some(token) = std::env::var("SHUTUP_AND_RUN_POLL_TOKEN")
        .ok()
        .filter(|t| !t.is_empty())
    {
        request = request.bearer_auth(token);
    }
    let response = request.send().await.map_err(|e| {
        format!(
            "--discover {shown}: {}",
            crate::config::mask_query(&e.to_string())
        )
    })?;
    let status = response.status();
    let bytes = response
        .bytes()
        .await
        .map_err(|e| format!("--discover {shown}: {e}"))?;
    if status != reqwest::StatusCode::OK || bytes.iter().all(u8::is_ascii_whitespace) {
        return Err(format!(
            "--discover {shown}: answered {status} with no relay for this PC"
        ));
    }
    parse_discovery(&bytes).map_err(|e| format!("--discover {shown}: {e}"))
}

/// This PC's name, as the poll body's `worker` says it.
pub(super) fn pc_name() -> String {
    ["COMPUTERNAME", "HOSTNAME"]
        .iter()
        .find_map(|key| std::env::var(key).ok())
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .map(|name| name.trim().chars().take(64).collect::<String>())
        .filter(|name| !name.is_empty())
        .unwrap_or_else(|| unnamed().to_string())
}

/// The name of a machine that has none: Android has no `/etc/hostname`.
pub(super) fn unnamed() -> &'static str {
    if crate::android::PHONE {
        "phone"
    } else {
        "pc"
    }
}

/// `--login ID:PASSWORD`: what the operator's backend chose for this PC.
/// The message never repeats the value: it carries the password.
pub(super) fn parse_login(text: &str) -> Result<(String, String), String> {
    match text.split_once(':') {
        Some((id, secret)) if valid_word(id, 1..=64) && valid_word(secret, 16..=128) => {
            Ok((id.to_string(), secret.to_string()))
        }
        _ => Err("--login ID:PASSWORD: the id 1 to 64 and the password 16 to 128 letters, digits, '-', '_' or '.'".to_string()),
    }
}

/// `--join sars://ID:PASSWORD@HOST:PORT?token=TOKEN`: the relay, the login
/// and the token in one line, as the owner's monitor writes it for a new
/// PC. `sars://` is TLS (with `&pin=SHA256` for a self-signed certificate),
/// `sar://` plain TCP. The message never repeats the value: it carries the
/// password.
pub(crate) fn parse_join(text: &str) -> Result<Discovered, String> {
    let bad = || {
        "--join: not an invitation; it looks like sars://ID:PASSWORD@HOST:PORT?token=TOKEN, as the monitor gave it"
            .to_string()
    };
    let text = text.trim();
    let (tls, rest) = match (text.strip_prefix("sars://"), text.strip_prefix("sar://")) {
        (Some(rest), _) => (true, rest),
        (None, Some(rest)) => (false, rest),
        _ => return Err(bad()),
    };
    let (rest, query) = rest.split_once('?').unwrap_or((rest, ""));
    let (mut token, mut pin) = (None, None);
    for pair in query.split('&').filter(|p| !p.is_empty()) {
        match pair.split_once('=') {
            Some(("token", value)) if token.is_none() => token = Some(value.to_string()),
            Some(("pin", value)) if pin.is_none() => {
                pin = Some(parse_pin(value, tls).map_err(|e| format!("--join: {e}"))?)
            }
            _ => return Err(bad()),
        }
    }
    // `sar://HOST:PORT` alone is a relay's public invitation (0.2.44): the
    // PC makes its own login, and the operator approves it in the monitor.
    let (login, relay) = match rest.rsplit_once('@') {
        Some((login, relay)) => (Some(login), relay),
        None => (None, rest),
    };
    let relay = relay.trim_end_matches('/');
    if !valid_target(relay) || token.as_deref().is_some_and(|t| !valid_word(t, 8..=256)) {
        return Err(bad());
    }
    let login = match login {
        Some(login) => Some(parse_login(login).map_err(|_| bad())?),
        None => None,
    };
    Ok(Discovered {
        relay: relay.to_string(),
        token,
        login,
        tls,
        pin,
    })
}

pub(super) async fn on_cli(dir: &Path, args: &[String]) -> Result<ExitCode, String> {
    let flags = crate::wsl::parse_flags(
        args,
        &[
            "--relay",
            "--discover",
            "--join",
            "--id",
            "--login",
            "--hours",
            "--max-day",
            "--token",
            "--wait",
            "--pin",
        ],
        &[
            "--metered",
            "--lend-on-presenting",
            "--mobile-data",
            "--at-boot",
            "--json",
            "--tls",
        ],
    )
    .map_err(|e| e.0)?;
    if flags.has("--mobile-data") && !crate::android::PHONE {
        return Err("--mobile-data is for a phone; on a PC, --metered".to_string());
    }
    if flags.has("--at-boot") && !cfg!(windows) {
        return Err(
            "--at-boot is for Windows: on Linux the unit, and on a phone Termux:Boot, already start at boot"
                .to_string(),
        );
    }
    if flags.get("--join").is_some()
        && ([
            "--relay",
            "--discover",
            "--login",
            "--id",
            "--token",
            "--pin",
        ]
        .iter()
        .any(|flag| flags.get(flag).is_some())
            || flags.has("--tls"))
    {
        return Err(
            "--join already has the relay, the login and the token: give it alone".to_string(),
        );
    }
    // An unreadable file holds this PC's id and password: never made again
    // over it, which would turn the PC into a new one without a word.
    let old = load_settings(dir).map_err(|e| unreadable(&e))?;
    let discovered = match (
        flags.get("--relay"),
        flags.get("--discover"),
        flags.get("--join"),
    ) {
        (Some(_), Some(_), _) => return Err("--relay or --discover, not both".to_string()),
        // Again on the relay already set, to change a condition: the
        // same PC, with the same password.
        (None, None, None)
            if old.is_none() || flags.has("--tls") || flags.get("--pin").is_some() =>
        {
            eprintln!("{}", usage());
            return Ok(ExitCode::from(2));
        }
        (None, None, None) => None,
        (_, _, Some(code)) => Some(parse_join(code)?),
        (_, Some(url), None) => Some(discover(url).await?),
        (Some(_), None, None) => None,
    };
    let relay = match (&discovered, flags.get("--relay"), &old) {
        (Some(found), _, _) => found.relay.clone(),
        (None, Some(relay), _) if valid_target(relay) => relay.to_string(),
        (None, None, Some(old)) => old.relay.clone(),
        (None, relay, _) => return Err(format!("--relay {}: give HOST:PORT", relay.unwrap_or(""))),
    };
    let relay = relay.as_str();
    // A flag wins over what the URL said.
    let login = match flags.get("--login") {
        Some(text) => Some(parse_login(text)?),
        None => discovered.as_ref().and_then(|d| d.login.clone()),
    };
    let id = match (&login, flags.get("--id")) {
        (Some(_), Some(_)) => {
            return Err("--login already names the id: leave out --id".to_string())
        }
        (Some((id, _)), None) => id.clone(),
        (None, Some(id)) if valid_word(id, 1..=64) => id.to_string(),
        (None, Some(id)) => {
            return Err(format!(
                "--id {id}: 1 to 64 letters, digits, '-', '_' or '.'"
            ))
        }
        (None, None) => old.as_ref().map_or_else(default_id, |o| o.id.clone()),
    };
    let hours = match flags.get("--hours") {
        Some(text) => {
            crate::lending::LendHours::parse(text).map_err(|e| format!("--hours: {e}"))?;
            Some(text.to_string())
        }
        None => None,
    };
    let max_day_bytes = match flags.get("--max-day") {
        Some(text) => match crate::bytesize::parse_qty(text) {
            Ok(n) if n > 0 => Some(n as u64),
            _ => return Err(format!("--max-day {text}: a size like 2g or 500m")),
        },
        None => None,
    };
    let wait = match flags.get("--wait") {
        Some(text) => match text.parse::<u64>() {
            Ok(secs) if (1..=600).contains(&secs) => Some(secs),
            _ => return Err(format!("--wait {text}: seconds, 1 to 600")),
        },
        None => None,
    };
    // Kept from the last `on` unless given: changing the hours must not
    // drop the relay's token.
    let relay_token = match flags.get("--token") {
        Some(token) if valid_word(token, 8..=256) => Some(token.to_string()),
        Some(_) => return Err("--token: 8 to 256 letters, digits, '-', '_' or '.'".to_string()),
        None => discovered
            .as_ref()
            .and_then(|d| d.token.clone())
            .or_else(|| old.as_ref().and_then(|o| o.relay_token.clone())),
    };
    // TLS from the invitation, the answer or --tls; and kept for the same
    // relay, so that `on --hours` never dials it in the clear again.
    let kept = old
        .as_ref()
        .filter(|o| o.relay == relay && o.relay_tls && discovered.is_none());
    let relay_tls =
        flags.has("--tls") || discovered.as_ref().is_some_and(|d| d.tls) || kept.is_some();
    let relay_pin = match flags.get("--pin") {
        Some(pin) => Some(parse_pin(pin, relay_tls).map_err(|e| format!("--pin: {e}"))?),
        None => discovered
            .as_ref()
            .and_then(|d| d.pin.clone())
            .or_else(|| kept.and_then(|o| o.relay_pin.clone())),
    };
    let since = crate::status::now_unix();
    let settings = Settings {
        enabled: true,
        relay: relay.to_string(),
        id,
        secret: match login {
            Some((_, secret)) => secret,
            None => old
                .as_ref()
                .map_or_else(crate::launcher::random_id, |o| o.secret.clone()),
        },
        lend_hours: hours,
        metered: flags.has("--metered"),
        lend_on_presenting: flags.has("--lend-on-presenting"),
        mobile_data: flags.has("--mobile-data"),
        max_day_bytes,
        relay_token,
        relay_tls,
        relay_pin,
        consent_at: crate::status::unix_to_iso(since),
        paused_until: None,
        // Kept while it stays on: `on --hours` must not move it to a logon.
        at_boot: flags.has("--at-boot") || old.as_ref().is_some_and(|o| o.enabled && o.at_boot),
    };
    let same_link = old
        .as_ref()
        .is_some_and(|o| o.enabled && o.same_link(&settings));
    std::fs::create_dir_all(dir).map_err(|e| format!("{}: {e}", dir.display()))?;
    write_settings(dir, &settings).map_err(|e| format!("{}: {e}", dir.join(FILE).display()))?;
    let started = start_process(dir, settings.at_boot)?;
    let mut value = json!({"ok": true, "enabled": true, "relay": settings.relay,
                           "id": settings.id, "started": started});
    let mut text = format!(
        "internet sharing is on: relay {}, id {}\n{started}",
        settings.relay, settings.id
    );
    let mut code = ExitCode::SUCCESS;
    if let Some(secs) = wait {
        let status = wait_settled(dir, &settings, since, same_link, secs);
        let connected = status.as_ref().is_some_and(|s| s.state == "connected");
        let mut lines = checks(
            &settings,
            status.as_ref().or(read_status(dir).as_ref()),
            crate::status::now_unix(),
        );
        if !connected && lines.iter().all(|c| c.ok) {
            lines = vec![check(
                "internet",
                false,
                format!("not connected to {} within {secs}s", settings.relay),
            )
            .coded(RELAY_UNREACHABLE)
            .with(settings.relay.clone())];
        }
        let port = status.as_ref().and_then(|s| s.proxy_port);
        value["connected"] = json!(connected);
        value["state"] = json!(status.as_ref().map(|s| s.state.clone()));
        value["proxy"] = json!(proxy_url(&settings, port, false));
        value["checks"] = crate::cli::checks_json(&lines);
        let (report, _) = crate::cli::report(&lines);
        text.push('\n');
        text.push_str(report.trim_end());
        if !connected {
            value["ok"] = json!(false);
            if let Some(bad) = lines.iter().find(|c| !c.ok) {
                value["code"] = json!(bad.code());
                value["error"] = json!(bad.detail);
            }
            crate::hints::attach(&mut value, 1);
            code = ExitCode::from(1);
        }
    } else {
        value["proxy"] = json!(proxy_url(&settings, None, false));
    }
    text.push_str(
        "\ngive the operator the proxy address with its password: `shutup-and-run internet credentials`\n\
         status: `shutup-and-run internet status`, or http://127.0.0.1:8788/",
    );
    print(flags.has("--json"), value, text);
    Ok(code)
}

/// `on --wait`: the first status the process wrote after `since` that is an
/// answer: connected (for a new login or relay, through a connection made
/// after `since`), refused or waiting. None when `secs` pass first.
pub(super) fn wait_settled(
    dir: &Path,
    settings: &Settings,
    since: i64,
    same_link: bool,
    secs: u64,
) -> Option<Status> {
    let deadline = std::time::Instant::now() + Duration::from_secs(secs);
    loop {
        if let Some(status) = read_status(dir).filter(|s| settled(s, settings, since, same_link)) {
            return Some(status);
        }
        if std::time::Instant::now() >= deadline {
            return None;
        }
        std::thread::sleep(Duration::from_millis(500));
    }
}

pub(super) fn settled(status: &Status, settings: &Settings, since: i64, same_link: bool) -> bool {
    let after = |iso: Option<&str>| {
        iso.and_then(crate::status::iso_to_unix)
            .is_some_and(|at| at >= since)
    };
    let fresh = after(Some(&status.updated_at))
        && status.id == settings.id
        && status.relay == settings.relay;
    fresh
        && match status.state.as_str() {
            "connected" => same_link || after(status.connected_since.as_deref()),
            "refused" | "waiting" => true,
            _ => false,
        }
}

/// `internet pause [--for 1h]` and `internet resume`: new streams wait, or
/// stop waiting. One already open goes on either way.
pub(super) fn pause_cli(dir: &Path, pause: bool, args: &[String]) -> Result<ExitCode, String> {
    let flags = crate::wsl::parse_flags(args, &["--for"], &["--json"]).map_err(|e| e.0)?;
    if !pause && flags.get("--for").is_some() {
        return Err("--for is for pause, not resume".to_string());
    }
    let now = crate::status::now_unix();
    let until = if pause {
        let span = flags.get("--for").unwrap_or("1h");
        let offset = crate::lending::offset_secs(feed(), now);
        let secs = crate::cli::pause_secs("--for", span, offset, now).ok_or(
            "--for takes a time from 1m to 7d, or day for the rest of the day: 30m, 2h, 1d, day",
        )?;
        Some(now + secs as i64)
    } else {
        None
    };
    let text = set_pause(dir, until)?;
    print(
        flags.has("--json"),
        json!({"ok": true, "paused_until": until.map(crate::status::unix_to_iso)}),
        text,
    );
    Ok(ExitCode::SUCCESS)
}

/// Writes the pause (None ends it) and says what happens, in one line.
pub(super) fn set_pause(dir: &Path, until: Option<i64>) -> Result<String, String> {
    let Some(mut settings) = load_settings(dir)
        .map_err(|e| unreadable(&e))?
        .filter(|s| s.enabled)
    else {
        return Err("internet sharing is off here: nothing to pause".to_string());
    };
    settings.paused_until = until;
    write_settings(dir, &settings).map_err(|e| format!("{}: {e}", dir.join(FILE).display()))?;
    Ok(match until {
        Some(until) => format!(
            "internet sharing paused until {} (UTC); connections already open go on",
            crate::status::unix_to_iso(until)
        ),
        None => "internet sharing resumed".to_string(),
    })
}

/// For `shutup-and-run status`: this mode's JSON, its line, and whether it
/// works. None when it was never turned on here.
pub fn summary() -> Option<(Value, String, bool)> {
    let dir = dir();
    let settings = match load_settings(&dir) {
        Ok(settings) => settings?,
        Err(e) => {
            let line = unreadable_check(&e);
            let value = json!({"enabled": null, "code": SETTINGS_UNREADABLE, "detail": e});
            return Some((value, format!("internet: {}", line.detail), false));
        }
    };
    let (value, _, code) = status_out(
        Some(&settings),
        read_status(&dir).as_ref(),
        crate::status::now_unix(),
    );
    let line = checks(
        &settings,
        read_status(&dir).as_ref(),
        crate::status::now_unix(),
    )
    .first()
    .map_or_else(String::new, |c| {
        if c.ok {
            c.detail.clone()
        } else {
            format!("{} ({})", c.detail, c.code())
        }
    });
    Some((value, line, code == 0))
}

/// Turns it off and removes the task or unit; with `forget`, also every
/// file of this mode. What it did, a line each.
pub fn off(dir: &Path, forget: bool) -> Result<Vec<String>, String> {
    let mut text = vec!["internet sharing is off".to_string()];
    match load_settings(dir) {
        Ok(Some(mut settings)) => {
            settings.enabled = false;
            write_settings(dir, &settings).map_err(|e| e.to_string())?;
        }
        Ok(None) => {}
        // Stopping needs nothing of it; the file stays for the person to
        // look at, unless `--forget` removes it below.
        Err(e) if !forget => text.push(format!("{e}: left as it is")),
        Err(_) => {}
    }
    text.push(stop_process());
    if forget {
        for file in [FILE, STATUS_FILE, LOG_FILE, LOCK_FILE] {
            let _ = std::fs::remove_file(dir.join(file));
        }
        let _ = std::fs::remove_file(dir.join(LOG_FILE).with_extension("log.1"));
        text.push("deleted the id, the password, the status and the log".to_string());
    }
    Ok(text)
}

/// `wsl uninstall`: nothing of this mode stays behind either.
pub fn remove_if_installed() -> Vec<String> {
    let dir = dir();
    if !dir.join(FILE).exists() {
        return Vec::new();
    }
    off(&dir, true).unwrap_or_else(|e| vec![format!("internet sharing: {e}")])
}

pub(super) fn off_cli(dir: &Path, args: &[String]) -> Result<ExitCode, String> {
    let flags = crate::wsl::parse_flags(args, &[], &["--forget", "--json"]).map_err(|e| e.0)?;
    let text = off(dir, flags.has("--forget"))?;
    print(
        flags.has("--json"),
        json!({"ok": true, "enabled": false, "forgot": flags.has("--forget")}),
        text.join("\n"),
    );
    Ok(ExitCode::SUCCESS)
}

pub(super) fn status_cli(dir: &Path, args: &[String]) -> Result<ExitCode, String> {
    let flags = crate::wsl::parse_flags(args, &[], &["--json"]).map_err(|e| e.0)?;
    let settings = match load_settings(dir) {
        Ok(settings) => settings,
        Err(e) => {
            let line = unreadable_check(&e);
            let value = json!({
                "enabled": null,
                "code": SETTINGS_UNREADABLE,
                "detail": e,
                "hint": crate::hints::hint(SETTINGS_UNREADABLE),
            });
            print(
                flags.has("--json"),
                value,
                format!("internet: {}", line.detail),
            );
            return Ok(ExitCode::from(1));
        }
    };
    let (value, text, code) = status_out(
        settings.as_ref(),
        read_status(dir).as_ref(),
        crate::status::now_unix(),
    );
    print(flags.has("--json"), value, text);
    Ok(ExitCode::from(code))
}

pub fn status_out(
    settings: Option<&Settings>,
    status: Option<&Status>,
    now: i64,
) -> (Value, String, u8) {
    let Some(settings) = settings else {
        return (
            json!({"ok": true, "enabled": false, "checks": []}),
            "internet sharing: off (never turned on here)".to_string(),
            0,
        );
    };
    let checks = checks(settings, status, now);
    let (report, healthy) = crate::cli::report(&checks);
    let mut text = report.trim_end().to_string();
    let port = status.and_then(|s| s.proxy_port);
    if settings.enabled {
        text.push_str(&format!(
            "\nproxy for the operator: {} (`shutup-and-run internet credentials` shows the password)",
            proxy_url(settings, port, false)
        ));
        if let Some(seen) = status.and_then(|s| s.network.as_ref()) {
            text.push_str(&format!(
                "\nnetwork: {}; {}",
                seen.text(),
                if settings.mobile_data {
                    "shares on mobile data too"
                } else {
                    "shares only on Wi-Fi"
                }
            ));
        }
        if let Some(battery) = status.and_then(|s| s.battery) {
            text.push_str(&format!(
                "\nbattery: {}; below {}% on its battery, new streams wait",
                battery.text(),
                crate::lending::BATTERY_MIN_PERCENT
            ));
        }
        if let Some(hours) = &settings.lend_hours {
            text.push_str(&format!("\nhours: {hours}"));
        }
        if let Some(max) = settings.max_day_bytes {
            let used = status.map_or(0, |s| s.day_bytes);
            text.push_str(&format!(
                "\ntoday: {} of {} a day",
                bytes_text(used),
                bytes_text(max)
            ));
        }
    }
    let mut value = json!({
        "ok": healthy,
        "enabled": settings.enabled,
        "relay": settings.relay,
        "id": settings.id,
        "proxy": proxy_url(settings, port, false),
        "lend_hours": settings.lend_hours,
        "metered": settings.metered,
        "lend_on_presenting": settings.lend_on_presenting,
        "max_day_bytes": settings.max_day_bytes,
        "relay_token": settings.relay_token.is_some(),
        "consent_at": settings.consent_at,
        "status": status,
        "checks": crate::cli::checks_json(&checks),
    });
    if crate::android::PHONE {
        value["mobile_data"] = json!(settings.mobile_data);
    }
    (value, text, if healthy { 0 } else { 1 })
}

pub(super) fn credentials_cli(dir: &Path, args: &[String]) -> Result<ExitCode, String> {
    let flags = crate::wsl::parse_flags(args, &[], &["--json", "--env"]).map_err(|e| e.0)?;
    let Some(settings) = load_settings(dir).map_err(|e| unreadable(&e))? else {
        return Err("internet sharing was never turned on here: `shutup-and-run internet on --relay HOST:PORT`".to_string());
    };
    let port = read_status(dir).and_then(|s| s.proxy_port);
    let url = proxy_url(&settings, port, true);
    if flags.has("--env") {
        // For a task's `env`: most HTTP libraries read these by themselves.
        println!("HTTPS_PROXY={url}\nHTTP_PROXY={url}");
        return Ok(ExitCode::SUCCESS);
    }
    print(
        flags.has("--json"),
        json!({"ok": true, "id": settings.id, "password": settings.secret, "proxy": url}),
        format!(
            "user: {}\npassword: {}\nproxy: {url}",
            settings.id, settings.secret
        ),
    );
    Ok(ExitCode::SUCCESS)
}

/// Starts `internet serve` now and at every logon or boot. What it did, in
/// one line (a few on a phone).
pub(super) fn start_process(dir: &Path, at_boot: bool) -> Result<String, String> {
    if crate::android::PHONE {
        return android_start(dir);
    }
    if cfg!(windows) {
        let data = crate::wsl::data_dir();
        std::fs::create_dir_all(&data).map_err(|e| format!("{}: {e}", data.display()))?;
        let exe = crate::wsl::install_exe_copy(&data).map_err(|e| e.0)?;
        if at_boot {
            crate::wsl::register_boot_task(&exe, TASK_NAME, "internet serve --background")
                .map_err(|e| e.0)?;
            return Ok(format!(
                "started; task {TASK_NAME} starts it at every boot, as SYSTEM, with no one logged on"
            ));
        }
        crate::wsl::register_named_task(&exe, TASK_NAME, "internet serve --background")
            .map_err(|e| e.0)?;
        return Ok(format!(
            "started; task {TASK_NAME} starts it at every logon"
        ));
    }
    if !Path::new("/run/systemd/system").exists() {
        return Ok("no systemd here: keep `shutup-and-run internet serve` running; `internet status` says `connected` a few seconds after it starts".to_string());
    }
    let exe = std::env::current_exe().map_err(|e| format!("current exe: {e}"))?;
    std::fs::write(UNIT_PATH, unit_text(&exe)).map_err(|e| format!("{UNIT_PATH}: {e}"))?;
    for args in [
        &["daemon-reload"][..],
        &["enable", "--now", "shutup-and-run-internet"][..],
    ] {
        let out = std::process::Command::new("systemctl")
            .args(args)
            .output()
            .map_err(|e| format!("systemctl: {e}"))?;
        if !out.status.success() {
            return Err(format!(
                "systemctl {}: {}",
                args.join(" "),
                String::from_utf8_lossy(&out.stderr).trim()
            ));
        }
    }
    Ok("started; systemd unit shutup-and-run-internet starts it at boot".to_string())
}

/// A phone: the process of another version (the binary was just updated)
/// is stopped, then the boot script is written and run unless the process
/// still runs. The lock is free only when no `internet serve` runs.
pub(super) fn android_start(dir: &Path) -> Result<String, String> {
    let free = || crate::lock::acquire(&dir.join(LOCK_FILE)).is_ok();
    let mut lines = Vec::new();
    let now = crate::status::now_unix();
    let old = read_status(dir).filter(|s| {
        s.version != env!("CARGO_PKG_VERSION")
            && s.pid > 1
            && crate::status::iso_to_unix(&s.updated_at).is_some_and(|at| now - at <= STALE_SECS)
    });
    if let Some(old) = old.filter(|_| !free()) {
        crate::android::terminate(old.pid);
        for _ in 0..50 {
            if free() {
                // What it last wrote is not the new process's: `--wait`
                // would read it as the answer, connected, in that second.
                let _ = std::fs::remove_file(dir.join(STATUS_FILE));
                break;
            }
            std::thread::sleep(Duration::from_millis(200));
        }
        lines.push(format!(
            "stopped {} (pid {}) to start {}",
            old.version,
            old.pid,
            env!("CARGO_PKG_VERSION")
        ));
    }
    lines.push(crate::android::start(!free())?);
    Ok(lines.join("\n"))
}

pub(super) fn stop_process() -> String {
    if cfg!(windows) {
        return crate::wsl::remove_named_task(TASK_NAME);
    }
    if crate::android::PHONE {
        return crate::android::stop();
    }
    if !Path::new(UNIT_PATH).exists() {
        return "a running `internet serve` stops within 5 seconds".to_string();
    }
    let _ = std::process::Command::new("systemctl")
        .args(["disable", "--now", "shutup-and-run-internet"])
        .output();
    let _ = std::fs::remove_file(UNIT_PATH);
    let _ = std::process::Command::new("systemctl")
        .arg("daemon-reload")
        .output();
    "removed systemd unit shutup-and-run-internet".to_string()
}

pub(crate) fn unit_text(exe: &Path) -> String {
    format!(
        "[Unit]\n\
         Description=shutup-and-run: lend this machine's internet connection\n\
         After=network-online.target\n\
         Wants=network-online.target\n\n\
         [Service]\n\
         ExecStart={} internet serve\n\
         Restart=on-failure\n\
         LimitNOFILE=65536\n\
         RestartSec=5\n\n\
         [Install]\n\
         WantedBy=multi-user.target\n",
        exe.display()
    )
}

// ---------------------------------------------------------------------------
// The page: read-only, loopback only
