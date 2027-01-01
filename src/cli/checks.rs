//! The checks of `doctor`, one function for each.

use super::*;

/// Room for more jobs at once, from what the last ones used: a warning that
/// names the limits that would fit. Nothing without enough readings.
pub fn capacity_check(
    settings: &Settings,
    history: &Path,
    machine: crate::jobs::Machine,
) -> Option<Check> {
    if !history.exists() {
        return None;
    }
    let jobs = crate::store::Store::open(history)
        .ok()?
        .recent(crate::jobs::DEFAULT_LIMIT)
        .ok()?;
    let summary = crate::jobs::summary(&jobs);
    let fit = crate::jobs::capacity_of(&summary, settings, machine)?;
    Some(
        soft(
            "capacity",
            false,
            format!(
                "the last {} jobs measured: {}; at max_job_memory {}, {} slots fit (now {})",
                summary.measured,
                crate::jobs::summary_text(&summary)
                    .split_once(": ")
                    .map_or("", |(_, rest)| rest),
                crate::jobs::size_value(fit.max_job_memory),
                fit.max_slots,
                settings.max_slots
            ),
        )
        .coded("ROOM_FOR_MORE_SLOTS"),
    )
}

/// What the service said about memory: how much to free before the next
/// job, how long new jobs waited for it, and the hours it ran short.
pub fn memory_checks(memory: &Value) -> Vec<Check> {
    let mut checks = Vec::new();
    let waited = |today: u64, week: u64| {
        format!(
            "new jobs waited for memory {} today, {} in 7 days",
            crate::memory::duration_text(today),
            crate::memory::duration_text(week)
        )
    };
    let today = memory["waited_today_secs"].as_u64().unwrap_or(0);
    let week = memory["waited_week_secs"].as_u64().unwrap_or(0);
    if let Some(bytes) = memory["to_free_bytes"].as_u64() {
        let place = match memory["short_of"].as_str() {
            Some("pc") => "this PC",
            Some("wsl2") => "WSL2",
            _ => "this machine",
        };
        checks.push(
            soft(
                "memory",
                false,
                format!(
                    "free about {} on {place} for the next job to start; {}",
                    crate::resources::human(bytes),
                    waited(today, week)
                ),
            )
            .coded("MEMORY_TO_FREE"),
        );
    } else if week > 0 {
        checks.push(check("memory", true, waited(today, week)));
    }
    if let (Some(when), Some(lend)) = (
        memory["short_hours"].as_str(),
        memory["suggested_lend_hours"].as_str(),
    ) {
        checks.push(
            soft(
                "memory-hours",
                false,
                format!("in the last 7 days memory ran short {when}"),
            )
            .coded("MEMORY_SHORT_HOURS")
            .with(lend),
        );
    }
    checks
}

/// The robots' folders (1.1.0): made here when they are not, as a job would.
pub(super) fn robot_files_check(settings: &Settings) -> Option<Check> {
    let storage = settings.robot_files.as_ref()?;
    let shown = storage.dir.display();
    Some(match storage.ready() {
        Ok(()) => check(
            "robot-files",
            true,
            format!("the robots' folders are in {shown}"),
        ),
        Err(err) => {
            soft("robot-files", false, format!("{shown}: {err}")).coded(crate::robotfiles::FOLDER)
        }
    })
}

/// The daily pass over images no job used for 30 days: always on, so this
/// line only says when it last ran and what it gave back.
/// The containers that are not jobs and whose log nothing bounds.
pub fn log_limit_check(list: &[crate::runtime::Container], limit: Option<u64>) -> Option<Check> {
    pub(super) const NAMED: usize = 5;
    let names: Vec<String> = list
        .iter()
        .filter(|c| !c.ours && c.log_json && !c.log_bounded)
        .map(|c| crate::diagnostics::clean(&c.name))
        .collect();
    if names.is_empty() {
        return None;
    }
    let more = match names.len().saturating_sub(NAMED) {
        0 => String::new(),
        n => format!(" and {n} more"),
    };
    let cut = match limit {
        Some(bytes) => format!("cut past {}", crate::resources::human(bytes)),
        None => "never cut (container_log_limit 0)".into(),
    };
    let detail = format!(
        "no limit on the log of {}{more}: {cut}",
        names[..names.len().min(NAMED)].join(", ")
    );
    Some(soft("container-logs", false, detail).coded("CONTAINER_LOG_UNLIMITED"))
}

/// A server's cleanup that has not run for this many days: it runs by
/// itself every 12 hours, so passes have been failing.
pub const CLEANUP_OVERDUE_DAYS: i64 = 8;

/// On a server with `cleanup_hours`, a last cleanup older than
/// `CLEANUP_OVERDUE_DAYS`. None before the first one: a new machine has
/// nothing to clean yet.
pub fn cleanup_overdue_check(
    settings: &Settings,
    last: Option<crate::store::Cleanup>,
    now: i64,
) -> Option<Check> {
    let hours = settings
        .cleanup_hours
        .as_ref()
        .filter(|_| settings.server)?;
    let last = last?;
    let days = (now - last.at) / 86_400;
    (days >= CLEANUP_OVERDUE_DAYS).then(|| {
        soft(
            "cleanup",
            false,
            format!(
                "the last cleanup that ended well was {days} days ago ({}); it runs by itself in cleanup_hours {}",
                crate::status::unix_to_iso(last.at),
                hours.text
            ),
        )
        .coded("CLEANUP_OVERDUE")
    })
}

pub fn cleanup_check(cleanup: &Value) -> Check {
    let days = crate::launcher::UNUSED_DAYS;
    let last = match (cleanup["at"].as_str(), cleanup["images"].as_u64()) {
        (Some(at), Some(images)) => format!(
            "last {at}: {images} removed, {} freed",
            crate::resources::human(cleanup["freed_bytes"].as_u64().unwrap_or(0))
        ),
        _ => "not run yet".to_string(),
    };
    check(
        "cleanup",
        true,
        format!("every day, the images no job used for {days} days are removed; {last}"),
    )
}

/// The clock inside WSL2 that the service could not set back to Windows'.
pub fn clock_check(lending: &Value) -> Option<Check> {
    let skew = lending["clock_skew_secs"].as_i64()?;
    let side = if skew > 0 { "ahead of" } else { "behind" };
    Some(
        soft(
            "clock",
            false,
            format!(
                "the clock inside WSL2 is {} s {side} Windows: times on the page, lend_hours and the end of a pause are off by that much",
                skew.abs()
            ),
        )
        .coded(crate::host::CLOCK_SKEW),
    )
}

/// What the service said about when it lends itself: a wait (outside
/// `lend_hours`, a low battery, a presentation), or a PC on its battery that
/// still takes jobs; else, under `lend_hours`, the time it was read at.
pub fn lending_check(lending: &Value) -> Option<Check> {
    if let Ok(hold) = serde_json::from_value::<crate::lending::Hold>(lending["hold"].clone()) {
        return Some(soft("lending", false, hold.detail).coded(&hold.code));
    }
    if let Some(percent) = lending["on_battery_percent"].as_u64() {
        return Some(
            soft(
                "lending",
                false,
                format!("the PC is on its battery at {percent}%; jobs still start"),
            )
            .coded(crate::lending::ON_BATTERY),
        );
    }
    // Inside lend_hours: say on which clock, so a wrong zone shows.
    let hours = lending["lend_hours"].as_str()?;
    let clock = lending["clock"].as_str().unwrap_or("?");
    Some(check(
        "lending",
        true,
        format!("inside lend_hours {hours} (now {clock})"),
    ))
}

/// The last job that ended, when it did not end well: a warning that names
/// the command printing its output.
pub fn last_job_check(history: &Path) -> Option<Check> {
    if !history.exists() {
        return None;
    }
    let store = crate::store::Store::open(history).ok()?;
    let job = store
        .recent(20)
        .ok()?
        .into_iter()
        .find(|j| j.is_finished())?;
    let why = crate::jobs::failure_of(&job)?;
    let detail = format!("job {} ({}): {why}", job.id, job.image);
    Some(if crate::joblogs::info(history, &job.id).is_some() {
        soft("last-job", false, detail)
            .coded("LAST_JOB_FAILED")
            .with(job.id)
    } else {
        soft("last-job", false, detail).coded("LAST_JOB_FAILED_NO_LOG")
    })
}

/// What only a running service can answer: its state, a pause, bans, the
/// poll URL as the service last saw it.
pub(super) async fn service_checks(found: &mut Found, settings: &Settings) {
    let mut checks = std::mem::take(&mut found.checks);
    let status = read_status(&crate::status::status_path(&settings.history_path));
    let now = crate::status::now_unix();
    let fresh = status
        .as_ref()
        .filter(|s| !crate::status::is_stale(s["updated_at"].as_str().unwrap_or(""), now));
    let last_error = fresh
        .and_then(|s| s["last_error"].as_str())
        .unwrap_or("")
        .to_string();
    checks.push(match fresh.map(|s| s["state"].as_str().unwrap_or("")) {
        Some(state @ ("idle" | "active" | "draining")) => check(
            "service",
            true,
            format!("running ({state}), listening on {}", settings.listen),
        ),
        Some("failed") if last_error.contains("listen") || last_error.contains("in use") => {
            check("service", false, format!("failed: {last_error}")).coded("SERVICE_PORT_IN_USE")
        }
        Some("failed") => {
            check("service", false, format!("failed: {last_error}")).coded("SERVICE_FAILED")
        }
        _ => check("service", false, "not running").coded("SERVICE_NOT_RUNNING"),
    });
    let in_force = crate::capacity::in_force(settings);
    checks.push(resources_check(
        &in_force,
        crate::resources::memory_total(),
        crate::resources::read(&crate::resources::disk_path(&settings.history_path)),
    ));
    checks.extend(certificate_check(settings));
    checks.extend(robot_files_check(&in_force));
    if settings.server && !settings.scripts {
        checks.push(cgroup_check(std::path::Path::new(
            "/sys/fs/cgroup/cgroup.controllers",
        )));
        if let Ok(docker) = crate::bollard_rt::connect_docker() {
            use crate::runtime::Runtime;
            let docker = crate::bollard_rt::BollardRuntime::new(docker, None);
            let list = tokio::time::timeout(Duration::from_secs(10), docker.containers());
            if let Ok(Ok(list)) = list.await {
                checks.extend(log_limit_check(&list, settings.container_log_limit));
            }
        }
    }
    if let Some(report) = fresh
        .and_then(|s| serde_json::from_value::<crate::safety::Report>(s["safety"].clone()).ok())
        .filter(|report| report.applies)
    {
        checks.push(safety_check(&report));
    }
    if let Some(check) = fresh.and_then(|s| lending_check(&s["lending"])) {
        checks.push(check);
    }
    if let Some(check) = fresh.and_then(|s| clock_check(&s["lending"])) {
        checks.push(check);
    }
    if let Some(status) = fresh {
        checks.extend(memory_checks(&status["memory"]));
        checks.push(cleanup_check(&status["cleanup"]));
    }
    if let Some(warning) = &settings.config_warning {
        checks.push(soft("config-in-use", false, warning.clone()).coded("CONFIG_FALLBACK_IN_USE"));
    }
    if settings.screen_view && !settings.status_page && !settings.server {
        checks.push(
            soft(
                "screen-view",
                false,
                "screen_view is on, but the local page that shows the screen is off",
            )
            .coded("SCREEN_VIEW_NO_PAGE"),
        );
    }

    // The flag itself, not the status file, which is up to a second behind.
    let pause = settings
        .history_path
        .exists()
        .then(|| crate::store::Store::open(&settings.history_path).ok())
        .flatten()
        .and_then(|store| {
            let paused = store.draining_at(now).unwrap_or(false);
            paused.then(|| store.paused_until(now).ok().flatten())
        });
    match pause {
        Some(Some(until)) => checks.push(
            soft(
                "paused",
                false,
                format!(
                    "the worker is paused until {}, and takes work again by itself then",
                    crate::status::unix_to_iso(until)
                ),
            )
            .coded("WORKER_PAUSED"),
        ),
        Some(None) => checks.push(
            soft("paused", false, "the worker is paused and takes no work").coded("WORKER_PAUSED"),
        ),
        None => {}
    }
    if settings.server && settings.history_path.exists() {
        let last = crate::store::Store::open(&settings.history_path)
            .ok()
            .and_then(|store| store.cleanup().ok().flatten());
        checks.extend(cleanup_overdue_check(settings, last, now));
    }
    if let Some(check) = last_job_check(&settings.history_path) {
        checks.push(check);
    }
    if let Some(check) = capacity_check(
        &in_force,
        &settings.history_path,
        crate::jobs::Machine::here(),
    ) {
        checks.push(check);
    }

    if settings.history_path.exists() {
        if let Ok(bans) =
            crate::store::Store::open(&settings.history_path).and_then(|store| store.list_bans(now))
        {
            let ips: Vec<String> = bans.iter().map(|b| b.ip.clone()).collect();
            if let Some(local) = ips.iter().find(|ip| ip.starts_with("127.") || *ip == "::1") {
                checks.push(
                    check(
                        "bans",
                        false,
                        format!(
                            "this machine's own address {local} is banned after wrong tokens (401)"
                        ),
                    )
                    .coded("LOCAL_ADDRESS_BANNED")
                    .with(local.clone()),
                );
            } else if !ips.is_empty() {
                checks.push(
                    soft("bans", false, format!("banned: {}", ips.join(", ")))
                        .coded("ADDRESS_BANNED"),
                );
            }
        }
    }

    match &settings.poll_url {
        None => checks
            .push(soft("poll", false, "no poll URL: the worker is idle").coded("POLL_URL_UNSET")),
        Some(raw_url) => {
            let url = raw_url;
            let reach = reach(url).await;
            // The query pairs the machine with a person: never printed.
            let url = &config::mask_query(url);
            let poll_error = fresh.and_then(|s| s["poll_error"].as_str());
            checks.push(match (reach, poll_error) {
                (Err(err), _) => check("poll", false, format!("cannot reach {url}: {err}"))
                    .coded("POLL_UNREACHABLE"),
                (Ok(()), Some(err)) if err.contains("not approved") => soft(
                    "poll",
                    false,
                    format!("{url} answers, and has not approved this machine ({err})"),
                )
                .coded("POLL_NOT_APPROVED")
                .with(settings.worker_name.clone()),
                (Ok(()), Some(err)) => match http_status_in(err) {
                    Some(status) => poll_answer_check(url, status, false),
                    None => check("poll", false, format!("{url}: {err}")).coded("POLL_ERROR"),
                },
                // A running service polled and had nothing to complain about.
                (Ok(()), None) if fresh.is_some() => {
                    check("poll", true, format!("{url} answers the service"))
                }
                // No service to say so: ask once, as `config check` does.
                (Ok(()), None) => match probe(settings, raw_url).await {
                    Ok(status) => poll_answer_check(url, status, true),
                    Err(err) => check("poll", false, format!("cannot reach {url}: {err}"))
                        .coded("POLL_UNREACHABLE"),
                },
            });
        }
    }
    if let Some(check) = settings
        .reach
        .as_ref()
        .and_then(|reach| reach_check(reach, fresh.map(|s| &s["reach"])))
    {
        checks.push(check);
    }
    found.checks = checks;
    found.status = status;
}

/// Present only while the config has `reach` and a running service says
/// how its connections to the relay are (`status.json`, `reach`).
pub fn reach_check(reach: &crate::reach::Reach, seen: Option<&serde_json::Value>) -> Option<Check> {
    let seen = seen?;
    let error = seen["error"].as_str().unwrap_or("no answer yet");
    Some(match seen["state"].as_str()? {
        "connected" => check(
            "relay",
            true,
            format!("reached through {} at {}", reach.relay, reach.url()),
        ),
        "refused" => check(
            "relay",
            false,
            format!("the relay {} refused this server: {error}", reach.relay),
        )
        .coded(crate::reach::REFUSED),
        _ => soft(
            "relay",
            false,
            format!("not connected to the relay {}: {error}", reach.relay),
        )
        .coded(crate::reach::NOT_CONNECTED)
        .with(reach.relay.clone()),
    })
}

/// Present only while passthrough is on: is there a certificate to give?
pub fn certificate_check(settings: &Settings) -> Option<Check> {
    if !settings.certificate_enabled {
        return None;
    }
    let found = crate::certificate::validate_imported(&settings.certificate_dir);
    Some(if found.ok {
        check(
            "certificate",
            true,
            format!(
                "passthrough is ON: every container gets the certificate (valid until {})",
                found.not_after.as_deref().unwrap_or("?")
            ),
        )
    } else {
        check("certificate", false, found.detail.clone()).coded(found.code)
    })
}

/// The limits in force, and whether the machine can take a job under them
/// right now. Never a hard failure: the worker runs, and waits.
/// A server runs many limited containers: cgroup v2 is where Docker's
/// memory and CPU limits and their readings are exact. v1 works, with a
/// warning.
pub fn cgroup_check(controllers: &Path) -> Check {
    match std::fs::read_to_string(controllers) {
        Ok(list) if list.contains("memory") && list.contains("cpu") => {
            check("cgroup", true, format!("v2: {}", list.trim()))
        }
        Ok(list) => soft(
            "cgroup",
            false,
            format!("v2 without the memory or cpu controller: {}", list.trim()),
        )
        .coded("CGROUP_V1"),
        Err(_) => {
            soft("cgroup", false, "v1 (no /sys/fs/cgroup/cgroup.controllers)").coded("CGROUP_V1")
        }
    }
}

pub fn resources_check(
    settings: &Settings,
    memory_total: Option<u64>,
    free: crate::resources::Free,
) -> Check {
    use crate::resources::human;
    let limits = crate::status::Limits::of(settings).line();
    if let Some(short) =
        crate::resources::shortage(free, settings.min_free_memory, settings.min_free_disk)
    {
        return soft(
            "resources",
            false,
            format!("{short}: no new job starts until it clears. {limits}"),
        )
        .coded(if short.resource == "disk" {
            "LOW_DISK"
        } else {
            "LOW_MEMORY"
        });
    }
    if let (Some(per_job), Some(total)) = (settings.max_job_memory, memory_total) {
        // On a server the limits add up against the memory less what the
        // machine keeps for itself.
        let (room, what) = if settings.server {
            (
                total.saturating_sub(settings.min_free_memory),
                "this machine commits to its jobs",
            )
        } else {
            (total, "this machine has")
        };
        let fit = (room / per_job.max(1)).max(1);
        if settings.max_slots as u64 > fit {
            return soft(
                "resources",
                false,
                format!(
                    "{} jobs of {} each is more than the {} {what}. {limits}",
                    settings.max_slots,
                    human(per_job),
                    human(room)
                ),
            )
            .coded("SLOTS_EXCEED_MEMORY")
            .with(fit.to_string());
        }
    }
    // A server warns before its disk refuses jobs: under twice the minimum.
    if let Some(disk) = free.disk.filter(|&disk| {
        settings.server && settings.min_free_disk > 0 && disk < 2 * settings.min_free_disk
    }) {
        return soft(
            "resources",
            false,
            format!(
                "disk free {} is near min_free_disk {}: below it every job is refused. {limits}",
                human(disk),
                human(settings.min_free_disk)
            ),
        )
        .coded("DISK_NEAR_MINIMUM");
    }
    let free_now = match (free.memory, free.disk) {
        (Some(memory), Some(disk)) => {
            format!("; free now: memory {}, disk {}", human(memory), human(disk))
        }
        _ => String::new(),
    };
    check("resources", true, format!("{limits}{free_now}"))
}

/// Can a TCP connection be opened to the poll URL's host? Nothing is sent,
/// so the poll URL sees no request and enrolls nobody.
/// The status in the service's own "poll returned 404 Not Found".
pub fn http_status_in(poll_error: &str) -> Option<u16> {
    poll_error
        .strip_prefix("poll returned ")?
        .split_whitespace()
        .next()?
        .parse()
        .ok()
}

/// What an HTTP status of the poll URL means. `url` is already masked.
/// `probe` is the config check's own request, which carries no token, so
/// 401 and 403 are the right answer to it; from the service they mean the
/// machine is not approved, which the doctor says before it gets here.
pub fn poll_answer_check(url: &str, status: u16, probe: bool) -> Check {
    let line = |ok: bool, detail: String| {
        if probe {
            // The service out there, not the config in here: a warning.
            soft("poll", ok, detail)
        } else {
            check("poll", ok, detail)
        }
    };
    match status {
        200..=299 => check("poll", true, format!("{url} answers (HTTP {status})")),
        401 | 403 if probe => check(
            "poll",
            true,
            format!("{url} answers and asks for the token (HTTP {status})"),
        ),
        429 => soft(
            "poll",
            false,
            format!("{url} answered HTTP 429: it asks this machine to slow down"),
        )
        .coded("POLL_RATE_LIMITED"),
        _ => line(
            false,
            format!("{url} answered HTTP {status}: that is not a poll endpoint, or it is failing"),
        )
        .coded("POLL_HTTP_ERROR"),
    }
}

/// One request to the poll URL that cannot take a task away: no token, and
/// `free_slots` 0. A poll endpoint answers 401, 403 or 204; a wrong path
/// answers 404. Returns the HTTP status.
pub(crate) async fn probe(settings: &Settings, url: &str) -> Result<u16, String> {
    let response = crate::poll::client()?
        .post(url)
        .header(reqwest::header::ACCEPT, "application/json")
        .json(&crate::poll::poll_body(settings, 0))
        .send()
        .await
        .map_err(|err| err.without_url().to_string())?;
    Ok(response.status().as_u16())
}

pub(crate) async fn reach(url: &str) -> Result<(), String> {
    let parsed = reqwest::Url::parse(url).map_err(|e| e.to_string())?;
    let host = parsed.host_str().ok_or("no host in the URL")?.to_string();
    let port = parsed.port_or_known_default().unwrap_or(443);
    match tokio::time::timeout(
        Duration::from_secs(8),
        tokio::net::TcpStream::connect((host.as_str(), port)),
    )
    .await
    {
        Ok(Ok(_)) => Ok(()),
        Ok(Err(err)) => Err(format!("{host}:{port}: {err}")),
        Err(_) => Err(format!("{host}:{port}: no answer in 8 s")),
    }
}
