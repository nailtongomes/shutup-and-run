//! `doctor`: what is looked at, its report, and what may not be in it.

use super::*;

/// Replace every secret with `***`. The last step before a report leaves
/// the machine, whatever text ended up in it.
pub fn scrub(text: &str, secrets: &[String]) -> String {
    let mut out = text.to_string();
    for secret in secrets {
        out = out.replace(secret.as_str(), config::MASK);
    }
    out
}

/// The diagnostic report: version, checks, the masked config and status.json.
pub fn diagnostic_report(
    platform: &str,
    checks: &[Check],
    config: Option<&Value>,
    status: Option<&Value>,
    secrets: &[String],
    recent: &[String],
) -> String {
    let (lines, healthy) = report(checks);
    let build = crate::devx::version_json();
    let mut text = format!(
        "shutup-and-run {} on {platform}\nbuild: {} {}, runtime {}, api {}\nresult: {}\n",
        env!("CARGO_PKG_VERSION"),
        build["platform"].as_str().unwrap_or("?"),
        build["architecture"].as_str().unwrap_or("?"),
        build["runtime"].as_str().unwrap_or("?"),
        build["api_version"].as_str().unwrap_or("?"),
        if healthy { "healthy" } else { "unhealthy" }
    );
    let ready = readiness(checks);
    text.push_str(&format!(
        "worker ready: {}\npoll endpoint: {}\n",
        if ready["worker_ready"] == true {
            "yes"
        } else {
            "no"
        },
        ready["poll_endpoint"].as_str().unwrap_or("?")
    ));
    // What a person triaging an issue looks for first, before the raw JSON.
    let failing: Vec<String> = checks.iter().filter(|c| !c.ok).map(|c| c.code()).collect();
    if !failing.is_empty() {
        text.push_str(&format!("codes: {}\n", failing.join(", ")));
    }
    if let Some(status) = status {
        if let Some(limits) =
            serde_json::from_value::<crate::status::Limits>(status["limits"].clone())
                .ok()
                .filter(|limits| !limits.profile.is_empty())
        {
            text.push_str(&format!("limits: {}\n", limits.line()));
        }
        for field in ["last_error", "poll_error", "waiting_for", "config_warning"] {
            if let Some(value) = status[field].as_str() {
                text.push_str(&format!("{field}: {value}\n"));
            }
        }
    }
    if let Some(config) = config {
        text.push_str(&format!(
            "certificate passthrough: {}\n",
            if config["certificate_enabled"] == true {
                "ON"
            } else {
                "off"
            }
        ));
    }
    text.push_str(&format!("\nchecks:\n{lines}"));
    if !recent.is_empty() {
        text.push_str("\nrecent warnings and errors:\n");
        for line in recent {
            text.push_str(&format!("{line}\n"));
        }
    }
    if let Some(config) = config {
        text.push_str(&format!("\nconfig (secrets masked):\n{config:#}\n"));
    }
    if let Some(status) = status {
        text.push_str(&format!("\nstatus.json:\n{status:#}\n"));
    }
    scrub(&text, secrets)
}

/// A link that opens a new issue with the report in it. Nobody is logged in
/// here: the person who opens the link is the one who submits it.
pub fn issue_url(report: &str, checks: &[Check]) -> String {
    let failing: Vec<&str> = checks
        .iter()
        .filter(|c| !c.ok && !c.soft)
        .map(|c| c.name.as_str())
        .collect();
    let title = if failing.is_empty() {
        "worker report".to_string()
    } else {
        format!("doctor: {} failed", failing.join(", "))
    };
    let mut body: String = report.chars().take(ISSUE_BODY_MAX).collect();
    if body.len() < report.len() {
        body.push_str("\n[cut to fit the URL]");
    }
    let body = format!("```\n{body}\n```\n");
    format!(
        "{ISSUES_URL}?template=worker-problem.md&title={}&body={}",
        percent(&title),
        percent(&body)
    )
}

pub(super) fn percent(text: &str) -> String {
    let mut out = String::with_capacity(text.len() * 3);
    for byte in text.bytes() {
        match byte {
            b'A'..=b'Z' | b'a'..=b'z' | b'0'..=b'9' | b'-' | b'_' | b'.' | b'~' => {
                out.push(byte as char)
            }
            _ => out.push_str(&format!("%{byte:02X}")),
        }
    }
    out
}

/// Two answers a program reads without walking the checks: can this machine
/// run a job, and did the poll URL answer as a poll endpoint? The second is
/// about the service out there, so it never decides the first.
///
/// `poll_endpoint` is `ok`, `error`, `disabled` (no poll URL is set) or
/// `not_checked` (the checks stopped before the poll URL); `poll_endpoint_ok`
/// is the same as true, false, or null for the last two.
pub fn readiness(checks: &[Check]) -> Value {
    let worker_ready = checks.iter().all(|c| c.ok || c.soft || c.name == "poll");
    let (state, ok) = match checks.iter().find(|c| c.name == "poll") {
        None => ("not_checked", None),
        Some(c) if c.code == "POLL_URL_UNSET" => ("disabled", None),
        Some(c) if c.ok => ("ok", Some(true)),
        Some(_) => ("error", Some(false)),
    };
    json!({"worker_ready": worker_ready, "poll_endpoint": state, "poll_endpoint_ok": ok})
}

/// The closing line when the only hard failure is the poll URL: the machine
/// itself is fine, and saying "something is wrong" would send its owner
/// looking for a fault that is not on it.
pub(super) fn integration_only(checks: &[Check]) -> bool {
    let failed = |c: &&Check| !c.ok && !c.soft;
    checks.iter().any(|c| failed(&c) && c.name == "poll")
        && !checks.iter().any(|c| failed(&c) && c.name != "poll")
}

pub(super) const POLL_ONLY_TEXT: &str =
    "the worker is ready to run jobs, but the poll URL did not answer as expected: \
     the fault is at the poll URL, not on this machine. Follow the `hint:` under `poll`.";

/// What `doctor` prints, from the checks and what the report needs.
pub fn doctor_out(
    platform: &str,
    checks: &[Check],
    config: Option<&Value>,
    status: Option<&Value>,
    secrets: &[String],
    recent: &[String],
    with_report: bool,
) -> Out {
    // Whatever a check quoted, no secret leaves in any of the outputs.
    let checks: Vec<Check> = checks
        .iter()
        .map(|c| Check {
            detail: scrub(&c.detail, secrets),
            hint: scrub(&c.hint(), secrets),
            ..c.clone()
        })
        .collect();
    let checks = checks.as_slice();
    let (lines, healthy) = report(checks);
    // The person's programs stay on the PC: not in a report that may be
    // posted as an issue.
    let shared: Vec<Check> = checks
        .iter()
        .filter(|c| c.code != crate::memory::PROGRAMS_CODE)
        .cloned()
        .collect();
    let full = diagnostic_report(platform, &shared, config, status, secrets, recent);
    let url = issue_url(&full, &shared);
    let mut text = lines;
    text.push_str(if healthy {
        "the worker is ready"
    } else if integration_only(checks) {
        POLL_ONLY_TEXT
    } else {
        "something is wrong: follow the `hint:` under each FAIL, then run the doctor again.\n\
         Still failing? `shutup-and-run doctor --report` prints a report and an issue link."
    });
    if with_report {
        text = format!(
            "{text}\n\n---- report (no secrets) ----\n{full}\n---- open an issue with it ----\n{url}"
        );
    }
    let mut json = json!({
        "ok": healthy,
        "checks": checks_json(checks),
        "config": config,
        "status": status,
        "report": full,
        "issue_url": url,
    });
    if let (Some(obj), Value::Object(more)) = (json.as_object_mut(), readiness(checks)) {
        obj.extend(more);
    }
    Out {
        code: if healthy { 0 } else { EXIT_FAILED },
        json,
        text,
    }
}

pub async fn doctor_cli(args: &[String]) -> ExitCode {
    let parsed = match parse_or_exit(args) {
        Ok(parsed) => parsed,
        Err(code) => return code,
    };
    let found = examine().await;
    let platform = format!("{} {}", std::env::consts::OS, std::env::consts::ARCH);
    let out = doctor_out(
        &platform,
        &found.checks,
        found.config.as_ref(),
        found.status.as_ref(),
        &found.secrets,
        &[],
        parsed.report,
    );
    let mut out = out;
    crate::hints::attach(&mut out.json, out.code);
    // The doctor's text goes to stdout even when unhealthy: it is the answer.
    if parsed.json {
        println!("{}", out.json);
    } else {
        println!("{}", out.text);
    }
    ExitCode::from(out.code)
}

pub struct Found {
    pub checks: Vec<Check>,
    pub config: Option<Value>,
    pub status: Option<Value>,
    pub secrets: Vec<String>,
}

/// The checks that run where the service runs: on Linux, or inside the
/// distribution on Windows.
pub(super) async fn examine() -> Found {
    let (mut found, settings) = base_checks().await;
    if let Some(settings) = settings {
        service_checks(&mut found, &settings).await;
    }
    // Internet sharing, only on a machine where it was turned on.
    found.checks.extend(crate::internet::checks_if_configured());
    found
}

/// The config and Docker: what every other check stands on. The settings
/// come back when there is something to run on, a fallback included.
pub async fn base_checks() -> (Found, Option<Settings>) {
    let mut checks = Vec::new();
    let mut config_shown = None;
    let mut secrets = Vec::new();
    let json_path = config::json_path_for_cli().ok();

    let settings = match &json_path {
        Some(path) => {
            let read = if path.exists() {
                config::read_json(path)
            } else {
                Err(ConfigError(format!("{} does not exist", path.display())))
            };
            if let Ok(map) = &read {
                secrets = config::secret_values(map);
                config_shown = Some(Value::Object(config::masked(map)));
            }
            match read.and_then(|map| Settings::from_json_map(&map)) {
                Ok(_) => checks.push(check("config", true, path.display().to_string())),
                Err(err) => checks.push(check("config", false, err.0).coded("CONFIG_INVALID")),
            }
            Some(Settings::load_json(path))
        }
        None => match Settings::load() {
            Ok(settings) => {
                checks.push(check("config", true, "config.toml and environment"));
                Some(settings)
            }
            Err(err) => {
                checks.push(check("config", false, err.0).coded("CONFIG_INVALID"));
                None
            }
        },
    };

    // Both config files in /etc/shutup-and-run: the service reads only one.
    if cfg!(unix) {
        let unit = std::fs::read_to_string(config::LINUX_UNIT).ok();
        let dir = Path::new(config::JSON_DEFAULT)
            .parent()
            .unwrap_or(Path::new("/"));
        if let Some(detail) = config::both_files(dir, unit.as_deref()) {
            checks.push(soft("config-files", false, detail).coded("CONFIG_FILES_BOTH"));
        }
    }

    // A Windows server has no Docker: its jobs are scripts (0.2.51).
    if let Some(settings) = settings.as_ref().filter(|s| s.scripts) {
        checks.push(python_check(settings));
        for (name, code, detail) in crate::ready::read().lines() {
            checks.push(match code {
                None => check(name, true, detail),
                Some(code) => soft(name, false, detail).coded(code),
            });
        }
        if let Some(folder) = &settings.local_scripts {
            let shown = folder.display();
            checks.push(match crate::local::list(folder) {
                Ok(found) => check(
                    "local-scripts",
                    true,
                    format!("{} scripts in {shown}", found.scripts.len()),
                ),
                Err(err) => soft("local-scripts", false, format!("{shown}: {err}"))
                    .coded(crate::local::MISSING),
            });
        }
        if let Some(folder) = &settings.local_outputs {
            let shown = folder.display();
            checks.push(match crate::outputs::list(folder, settings) {
                Ok(_) => check(
                    "local-outputs",
                    true,
                    format!("the files of {shown} can be downloaded with the token"),
                ),
                Err(err) => soft("local-outputs", false, format!("{shown}: {err}"))
                    .coded(crate::outputs::MISSING),
            });
        }
        if settings.desktop_view {
            checks.push(match crate::desktop::connect(settings).await {
                Ok(_) => check(
                    "desktop",
                    true,
                    "the VNC server on 127.0.0.1 answers and has a screen",
                ),
                Err((code, detail)) => soft("desktop", false, detail).coded(code),
            });
        }
    } else {
        let docker = match crate::bollard_rt::connect_docker() {
            Ok(docker) => tokio::time::timeout(Duration::from_secs(10), docker.ping())
                .await
                .map_err(|_| "no answer in 10 s".to_string())
                .and_then(|r| r.map(|_| ()).map_err(|e| e.to_string())),
            Err(err) => Err(err),
        };
        checks.push(match docker {
            Ok(()) => check("docker", true, "answers"),
            Err(err) => check("docker", false, err).coded("DOCKER_UNAVAILABLE"),
        });
    }

    checks.extend(settings.as_ref().and_then(poll_interval_check));
    (
        Found {
            checks,
            config: config_shown,
            status: None,
            secrets,
        },
        settings,
    )
}

/// The program that runs a `.py` script on a Windows server answers. Soft:
/// a server of `.ps1`, `.cmd` or `.exe` scripts needs no Python.
pub(super) fn python_check(settings: &Settings) -> Check {
    let answered = std::process::Command::new(&settings.python)
        .arg("--version")
        .stdin(std::process::Stdio::null())
        .output()
        .ok()
        .filter(|out| out.status.success())
        .map(|out| {
            let text = if out.stdout.is_empty() {
                out.stderr
            } else {
                out.stdout
            };
            String::from_utf8_lossy(&text).trim().to_string()
        });
    match answered {
        Some(version) => check(
            "python",
            true,
            format!(
                "{version}; scripts kept in {}",
                settings.scripts_dir.display()
            ),
        ),
        None => soft(
            "python",
            false,
            format!("{} did not answer to --version", settings.python),
        )
        .coded("PYTHON_NOT_FOUND")
        .with(settings.python.clone()),
    }
}

/// The settings as the service would load them, for a command that only
/// reads them. None when they cannot be read.
pub fn settings_for_cli() -> Option<Settings> {
    match config::json_path_for_cli() {
        Ok(path) if path.exists() => Some(Settings::load_json(&path)),
        _ => Settings::load().ok(),
    }
}
