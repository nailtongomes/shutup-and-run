//! The web panel's daily analysis link (0.2.58): `GET /a/SECRET`, a JSON
//! of what the panel already reads, prepared for a diagnosis by a person
//! or an AI the owner gives the link to.
//!
//! The secret is the HMAC-SHA256 of the day (UTC) under a key kept in
//! `web-analysis.json`: a new one every day, the day before's still taken
//! for `GRACE_SECS` after midnight, and a new key (**Rotate now** on `/web`)
//! ends both. What goes out is chosen field by field here: counts, codes,
//! times and sizes. Servers, relays and images are pseudonyms, the HMAC of
//! their name under the same key, stable from day to day until the key
//! changes. Never a name, an address, a token, a job's id, `job_key`,
//! `concurrency_key`, env, command, callback or log, a client's label, or
//! a visitor's address.

use serde_json::{json, Map, Value};

/// The day before's secret still opens this long into the new day: a link
/// pasted just before midnight (UTC) is still read just after.
pub const GRACE_SECS: i64 = 3600;
/// Ended jobs per server, by default and at most (`?ended=N`).
pub const ENDED_DEFAULT: usize = 200;
pub const ENDED_MAX: usize = 500;

/// The day (UTC) of a time, as days since 1970-01-01.
pub fn day_of(now: i64) -> i64 {
    now.div_euclid(86_400)
}

/// `YYYY-MM-DD` of a day.
pub fn date_of(day: i64) -> String {
    crate::status::unix_to_iso(day * 86_400)[..10].to_string()
}

fn hmac_hex(key: &[u8], message: &str) -> String {
    let key = ring::hmac::Key::new(ring::hmac::HMAC_SHA256, key);
    ring::hmac::sign(&key, message.as_bytes())
        .as_ref()
        .iter()
        .map(|b| format!("{b:02x}"))
        .collect()
}

/// The secret of a day under `key`: 64 hex characters.
pub fn secret_of(key: &[u8], day: i64) -> String {
    hmac_hex(key, &format!("shutup-and-run analysis {}", date_of(day)))
}

/// The secrets that open at `now`: today's, and the day before's in the
/// first `GRACE_SECS` of today.
pub fn secrets_at(key: &[u8], now: i64) -> Vec<String> {
    let day = day_of(now);
    let mut out = vec![secret_of(key, day)];
    if now - day * 86_400 < GRACE_SECS {
        out.push(secret_of(key, day - 1));
    }
    out
}

/// Names become pseudonyms: `s-` a server, `r-` a relay, `i-` an image
/// with its tag, `f-` the same image without it (its family).
pub struct Pseudo<'a> {
    key: &'a [u8],
}

impl<'a> Pseudo<'a> {
    pub fn new(key: &'a [u8]) -> Self {
        Pseudo { key }
    }

    pub fn id(&self, kind: &str, text: &str) -> String {
        let hex = hmac_hex(self.key, &format!("id\n{kind}\n{text}"));
        format!("{kind}-{}", &hex[..10])
    }
}

/// An image without its tag, digest or pin: the same robot across its
/// versions. A script's address (a Windows server) loses its `#sha256=`.
pub fn family(image: &str) -> &str {
    // A Windows server's own script: its `:` is no tag's.
    if crate::local::is(image) {
        return image;
    }
    let image = image.split('#').next().unwrap_or(image);
    let image = image.split('@').next().unwrap_or(image);
    // A tag is after the last `/`; a `:` before it is a registry's port.
    match image.rfind(':') {
        Some(at) if !image[at..].contains('/') && !image.contains("://") => &image[..at],
        _ => image,
    }
}

fn pick(from: &Value, keys: &[&str]) -> Value {
    let mut out = Map::new();
    for key in keys {
        if let Some(v) = from.get(*key) {
            out.insert((*key).to_string(), v.clone());
        }
    }
    Value::Object(out)
}

const MACHINE: [&str; 15] = [
    "profile",
    "os",
    "cpus",
    "load1",
    "cpu_busy_cores",
    "network_bytes_per_sec",
    "max_job_cpus",
    "max_job_memory_bytes",
    "memory_total_bytes",
    "memory_available_bytes",
    "min_free_memory_bytes",
    "disk_free_bytes",
    "min_free_disk_bytes",
    "shortage",
    "last_cleanup",
];

/// What the server's own service, and the program that shows its desktop,
/// take (0.4.2): figures only, field by field.
fn own_use(health: &Value) -> Value {
    let own = &health["own_use"];
    if !own.is_object() {
        return Value::Null;
    }
    let figures = |of: &Value, keys: &[&str]| of.is_object().then(|| pick(of, keys));
    let used = ["memory_bytes", "cpu_cores"];
    json!({
        "service": figures(&own["service"], &["memory_bytes", "cpu_cores", "memory_peak_bytes"]),
        "remote": figures(&own["remote"], &used),
        "screens_open": own["screens_open"].as_u64(),
        "last_screen": figures(
            &own["last_screen"],
            &["ended_at", "secs", "memory_bytes", "cpu_cores", "cpu_cores_peak", "sent_bytes"],
        ),
    })
}

/// The columns of `running.rows` and `ended.rows`.
pub const RUNNING_COLUMNS: [&str; 8] = [
    "phase",
    "started_at",
    "cpu_ms",
    "memory_peak_bytes",
    "network_bytes",
    "pull_done_bytes",
    "image",
    "family",
];
pub const ENDED_COLUMNS: [&str; 12] = [
    "started_at",
    "ended_at",
    "duration_secs",
    "reason",
    "exit_code",
    "oom_killed",
    "cpu_ms",
    "memory_peak_bytes",
    "network_bytes",
    "disk_bytes",
    "image",
    "family",
];

fn image_ids(p: &Pseudo, job: &Value) -> (Value, Value) {
    match job["image"].as_str() {
        Some(image) => (json!(p.id("i", image)), json!(p.id("f", family(image)))),
        None => (Value::Null, Value::Null),
    }
}

fn running_row(p: &Pseudo, job: &Value) -> Value {
    let (image, family) = image_ids(p, job);
    json!([
        job["phase"],
        job["started_at"],
        job["cpu_ms"],
        job["memory_peak_bytes"],
        job["network_bytes"],
        job["pull_done_bytes"],
        image,
        family
    ])
}

fn ended_row(p: &Pseudo, job: &Value) -> Value {
    let (image, family) = image_ids(p, job);
    json!([
        job["started_at"],
        job["ended_at"],
        job["duration_secs"],
        job["reason"],
        job["exit_code"],
        job["oom_killed"].as_bool().unwrap_or(false),
        job["cpu_ms"],
        job["memory_peak_bytes"],
        job["network_bytes"],
        job["disk_bytes"],
        image,
        family
    ])
}

/// The 50th and 90th percentiles and the most of some numbers.
fn spread(mut values: Vec<f64>) -> Value {
    if values.is_empty() {
        return Value::Null;
    }
    values.sort_by(f64::total_cmp);
    let at = |q: f64| values[((values.len() - 1) as f64 * q).round() as usize];
    json!({"n": values.len(), "p50": at(0.5), "p90": at(0.9), "max": values[values.len() - 1]})
}

/// What the ended rows say at a glance: how they ended, how long they
/// took and what memory they reached, all together and by family.
fn ended_summary(rows: &[Value]) -> Value {
    let col = |name: &str| ENDED_COLUMNS.iter().position(|c| *c == name).unwrap();
    let (reason, duration, peak, oom, family, started) = (
        col("reason"),
        col("duration_secs"),
        col("memory_peak_bytes"),
        col("oom_killed"),
        col("family"),
        col("started_at"),
    );
    let numbers = |rows: &[&Value], i: usize| -> Vec<f64> {
        rows.iter().filter_map(|r| r[i].as_f64()).collect()
    };
    let reasons = |rows: &[&Value]| -> Value {
        let mut out = std::collections::BTreeMap::<String, u64>::new();
        for r in rows {
            *out.entry(r[reason].as_str().unwrap_or("?").to_string())
                .or_default() += 1;
        }
        json!(out)
    };
    let all: Vec<&Value> = rows.iter().collect();
    let mut families = std::collections::BTreeMap::<String, Vec<&Value>>::new();
    for r in &all {
        families
            .entry(r[family].as_str().unwrap_or("?").to_string())
            .or_default()
            .push(r);
    }
    let started: Vec<i64> = all.iter().filter_map(|r| r[started].as_i64()).collect();
    json!({
        "jobs": all.len(),
        // 0.4.2: with what they used. The others ended before a reading.
        "measured": numbers(&all, peak).len(),
        "from": started.iter().min(),
        "to": started.iter().max(),
        "reasons": reasons(&all),
        "cancelled": all.iter().filter(|r| r[reason] == crate::REASON_LAUNCHER).count(),
        "oom_killed": all.iter().filter(|r| r[oom] == true).count(),
        "duration_secs": spread(numbers(&all, duration)),
        "memory_peak_bytes": spread(numbers(&all, peak)),
        "by_family": families.iter().map(|(f, rows)| (f.clone(), json!({
            "jobs": rows.len(),
            "reasons": reasons(rows),
            "duration_secs": spread(numbers(rows, duration)),
            "memory_peak_bytes": spread(numbers(rows, peak)),
        }))).collect::<Map<String, Value>>(),
    })
}

/// Project only counts from the administrative report. In particular its
/// attention rows contain real server names, job keys and repeat IDs.
pub fn overview(report: &Value, observation: &Value, servers: &[Value]) -> Value {
    let capacity = &report["capacity"];
    let tasks = &report["automations"];
    let count = |severity: &str| observation["counts"][severity].as_u64().unwrap_or_default();
    let sum = |field: &str| {
        servers
            .iter()
            .filter_map(|s| s["ended"]["summary"][field].as_u64())
            .sum::<u64>()
    };
    json!({
        "servers_under_pressure":servers.iter().filter(|s| s["answers"]==true && s["stale"]!=true && pressure(&s["health"]).is_some()).count(),
        "servers":servers.len(),"fresh_servers":capacity["servers_reporting"],
        "unavailable_servers":report["data_quality"]["servers_missing"],
        "slots_total":capacity["slots_total"],"slots_used":capacity["slots_used"],
        "slots_free":capacity["slots_free"],"overcommitted_servers":capacity["overcommitted_servers"],
        "failing":tasks["failing"],"warning":tasks["warning"],"overdue":tasks["overdue"],
        "critical_findings":count("critical"),"warning_findings":count("warning"),
        "ended_sample":{"jobs":sum("jobs"),"cancelled":sum("cancelled"),"oom_killed":sum("oom_killed")}
    })
}

fn pressure(h: &Value) -> Option<&'static str> {
    let m = &h["machine"];
    let below = |free: &str, min: &str| matches!((m[free].as_u64(),m[min].as_u64()),(Some(a),Some(b)) if a<b);
    if below("disk_free_bytes", "min_free_disk_bytes") {
        Some("CHECK_DISK_SPACE")
    } else if below("memory_available_bytes", "min_free_memory_bytes") {
        Some("CHECK_MEMORY_PRESSURE")
    } else if m["shortage"].is_object()
        || matches!((h["slots_used"].as_u64(),h["slots_total"].as_u64()),(Some(u),Some(n)) if u>n)
    {
        Some("REVIEW_CAPACITY")
    } else {
        None
    }
}

/// Only already-anonymized fields enter the compact view.
pub fn compact_server(s: &Value) -> Value {
    let h = &s["health"];
    let mut out = pick(
        s,
        &[
            "id",
            "stale",
            "answers",
            "last_success_age_secs",
            "code",
            "stopped",
        ],
    );
    out["health"] = pick(
        h,
        &[
            "draining",
            "upgrading",
            "slots_used",
            "slots_free",
            "slots_total",
        ],
    );
    out["ended"] = pick(&s["ended"]["summary"], &["jobs", "oom_killed", "cancelled"]);
    out["ended"]["available"] = s["ended"]["available"].clone();
    out["ended"]["stale"] = s["ended"]["stale"].clone();
    let action = if s["stopped"] == true {
        Some("CHECK_CREDENTIALS")
    } else if s["answers"] != true {
        Some("CHECK_CONNECTIVITY")
    } else if s["stale"] == true {
        Some("WAIT_FOR_FRESH_DATA")
    } else {
        pressure(h)
    };
    out["recommended_action"] = json!(action);
    out
}

/// One server of the monitor's state (`Monitor::state`), and the ended
/// jobs read for this answer (`None`: the ones the page last read).
pub fn server(p: &Pseudo, s: &Value, ended: Option<&Value>) -> Value {
    let name = s["name"].as_str().unwrap_or("");
    let health = &s["health"];
    let metrics = &s["metrics"];
    let running: Vec<Value> = s["jobs"]["jobs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|j| running_row(p, j))
        .collect();
    let (source, ended) = match ended {
        Some(e) => ("read now", e),
        None => ("the page's last reading", &s["ended"]),
    };
    let ended: Vec<Value> = ended["jobs"]
        .as_array()
        .into_iter()
        .flatten()
        .map(|j| ended_row(p, j))
        .collect();
    let mut metrics_out = pick(
        metrics,
        &[
            "refusals",
            "ended",
            "prepare_failures",
            "pulls",
            "pull_secs",
            "starts",
            "start_secs",
        ],
    );
    if let (Some(out), Some(images)) = (metrics_out.as_object_mut(), metrics["images"].as_object())
    {
        out.insert("images_prepared".into(), json!(images.len()));
    }
    json!({
        "id": p.id("s", name),
        "stale": s["stale"] == true || s["ok_at"].is_null(),
        "stale_after_secs": crate::monitor::STALE_SECS,
        "answers": s["code"].is_null() && !s["ok_at"].is_null(),
        "code": s["code"],
        "stopped": s["stopped"],
        "checked_at": s["checked_at"],
        "ok_at": s["ok_at"],
        "failing_since": s["failing_since"],
        "version": health["version"],
        "health": health.is_object().then(|| {
            let mut h = pick(
                health,
                &["status", "draining", "upgrading", "mode", "slots_total", "slots_used", "slots_free", "repeats", "repeats_waiting"],
            );
            h["machine"] = pick(&health["machine"], &MACHINE);
            h["own_use"] = own_use(health);
            h
        }),
        "metrics": metrics.is_object().then_some(metrics_out),
        "history": s["history"],
        "running": {"columns": RUNNING_COLUMNS, "rows": running},
        "ended": {
            "source": source,
            "summary": ended_summary(&ended),
            "columns": ENDED_COLUMNS,
            "rows": ended,
        },
    })
}

/// One relay of the monitor's state: its PCs counted, never named.
pub fn relay(p: &Pseudo, r: &Value) -> Value {
    let pcs: Vec<&Value> = r["pcs"].as_array().into_iter().flatten().collect();
    let connected = pcs.iter().filter(|pc| pc["connected"] == true).count();
    let waiting: Vec<&str> = pcs
        .iter()
        .filter_map(|pc| pc["waiting"]["code"].as_str())
        .collect();
    let mut waits = std::collections::BTreeMap::<&str, u64>::new();
    for code in &waiting {
        *waits.entry(code).or_default() += 1;
    }
    let mut versions = std::collections::BTreeMap::<String, u64>::new();
    for pc in &pcs {
        let v = pc["version"].as_str().unwrap_or("before 0.2.43");
        *versions.entry(v.to_string()).or_default() += 1;
    }
    let sum = |key: &str| -> u64 { pcs.iter().filter_map(|pc| pc[key].as_u64()).sum() };
    let seen = r["seen"].as_object().map_or(0, Map::len);
    json!({
        "id": p.id("r", r["name"].as_str().unwrap_or("")),
        "tls": r["tls"],
        "answers": r["code"].is_null() && !r["ok_at"].is_null(),
        "code": r["code"],
        "checked_at": r["checked_at"],
        "ok_at": r["ok_at"],
        "certificate_days_left": r["certificate"]["days_left"],
        "pcs": {
            "listed": pcs.len(),
            "connected": connected,
            "waiting": waits,
            "seen_before": seen,
            "down": seen.saturating_sub(connected + waiting.len()),
            "suspended": pcs.iter().filter(|pc| pc["suspended"] == true).count(),
            "public": pcs.iter().filter(|pc| pc["public"] == true).count(),
            "versions": versions,
            "streams": sum("streams"),
            "users": sum("users"),
            "busy": sum("busy"),
            "sent_bytes": sum("sent_bytes"),
            "received_bytes": sum("received_bytes"),
        },
        "servers_through_it": r["servers"].as_array().map_or(0, Vec::len),
        "suspect_addresses": r["suspects"].as_array().map_or(0, Vec::len),
    })
}

/// The access log's lines since a time, counted by what was done: the
/// part before the first `:` or space (`cancel:JOB` is `cancel`,
/// `link_blocked x10` is `link_blocked`). No address, no link's id.
pub fn access_counts(entries: &[Value], since: i64) -> Value {
    let mut out = std::collections::BTreeMap::<String, u64>::new();
    for e in entries.iter().filter(|e| e["at"].as_i64() >= Some(since)) {
        let what = e["what"].as_str().unwrap_or("?");
        let what = what.split([':', ' ']).next().unwrap_or(what);
        let what = what.trim_start_matches("POST").trim_start_matches("GET");
        let what = if what.is_empty() {
            // `POST /api/...`: the route, without ids (none are in paths).
            e["what"].as_str().unwrap_or("?")
        } else {
            what
        };
        *out.entry(what.to_string()).or_default() += 1;
    }
    json!(out)
}

/// What the panel noticed (`src/observe.rs`), pseudonymous like the rest:
/// a job's id goes, its family stays as `f-`; evidence is numbers, the
/// relay's own flag names and versions.
pub fn observation(
    p: &Pseudo,
    findings: &[crate::observe::Finding],
    panel: &[crate::observe::Finding],
    base: &std::collections::BTreeMap<String, Value>,
) -> Value {
    let mut by_severity = std::collections::BTreeMap::<&str, u64>::new();
    let rows: Vec<Value> = findings
        .iter()
        .chain(panel)
        .map(|f| {
            *by_severity.entry(f.severity).or_default() += 1;
            json!({
                "code": f.code,
                "severity": f.severity,
                "where": if f.server.is_some() { "server" } else if f.relay.is_some() { "relay" } else { "panel" },
                "server": f.server.as_deref().map(|n| p.id("s", n)),
                "relay": f.relay.as_deref().map(|n| p.id("r", n)),
                "family": f.family.as_deref().map(|n| p.id("f", n)),
                "job_started_at": f.started_at,
                "since": f.since,
                "acknowledged": f.acknowledged,
                "evidence": f.evidence,
                "hint": f.hint(crate::hints::Lang::En),
            })
        })
        .collect();
    let base: Map<String, Value> = base
        .iter()
        .map(|(name, b)| {
            let families: Map<String, Value> = b["families"]
                .as_object()
                .into_iter()
                .flatten()
                .map(|(family, v)| (p.id("f", family), v.clone()))
                .collect();
            (
                p.id("s", name),
                json!({
                    "since": b["since"],
                    "learning_until": b["learning_until"],
                    "version": b["version"],
                    "hours": b["hours"],
                    "families": families,
                }),
            )
        })
        .collect();
    json!({
        "counts": by_severity,
        "findings": rows,
        "hour_columns": crate::observe::HOUR_COLUMNS,
        "base_days": crate::observe::BASE_DAYS,
        "base": base,
    })
}

/// For whoever reads it: what it is and where to look.
pub const ABOUT: [&str; 14] = [
    "shutup-and-run web panel: a daily snapshot for diagnosis, made from what the panel already reads of its servers (/health, /metrics, /v1/jobs) and relays (/pcs). Times are Unix seconds (UTC); sizes are bytes.",
    "Servers, relays and images are pseudonyms (s-, r-, i-, f-), stable from day to day until the owner rotates the key. f- is an image without its tag: one robot across its versions; i- changes with the version.",
    "servers[].ended.rows are the newest ended jobs (columns in ended.columns); ended.summary has them counted by reason, and duration and memory peak as p50/p90/max, also by family.",
    "Ended reasons (0.3.0), with the next step: exited with exit_code 0 is a success; exited with another code is the job's own failure (its log, on the panel, says why); timeout_kill ran past its timeout_secs (stuck, or a timeout too short for the image now); oom_killed used all its memory limit (more memory, or a lighter job); start_failed ran no container (an image not prepared, Docker); interrupted: the server, Docker or the machine stopped under it, and it is not run again; launcher_kill was cancelled on request (the monitor, a client's link, DELETE /v1/jobs).",
    "Regressions: compare a family's reasons, durations and memory peaks before and after a version change (servers[].version, ended.rows by started_at); look for more timeout_kill, oom_killed, interrupted or exited with a non-zero exit_code.",
    "Capacity: health.slots_* and history (one point per reading: slots and memory); metrics.refusals by reason (no_slots, memory_committed, concurrency_key_busy...) say when work was turned away; machine.shortage says what holds a push now. machine.os windows is a Windows server: its jobs are scripts, it has no load, and machine.cpu_busy_cores is the processors in use (0.4.2).",
    "What the service itself takes (0.4.2): health.own_use.service, and own_use.remote for the program that shows a Windows server's desktop (TightVNC), in memory and cores; last_screen is the most both held, and what they took, the last time the desktop was open. ended.summary.measured is how many of the jobs have figures of use: the rest ended before the first reading.",
    "Images: metrics.pulls/pull_secs and starts/start_secs are counts and seconds since the server's process started; prepare_failures counts failed image pulls.",
    "Relays: PCs counted by state, their versions, streams and bytes; down is a PC seen before that is neither connected nor waiting.",
    "panel: client links counted by state (live, paused, removed, expired) and permission, and the access log's last 24 hours counted by what was done.",
    "Not in it, by design: names, addresses, tokens, job ids, job_key, concurrency_key, env, command, callback, logs, clients' names and visitors' addresses.",
    "observation: what the panel noticed, most severe first, each with a code, severity (critical, warning, notice), since, numeric evidence, acknowledged (the owner marked it as known) and the project's hint. Threats: OBSERVE_HOST_BUSY_WITHOUT_JOBS and OBSERVE_HOST_LOAD_ABOVE_JOBS are CPU used by something that is not a job (a crypto miner, a stray service); OBSERVE_JOB_CPU_SUSTAINED, OBSERVE_JOB_NETWORK_UNUSUAL and OBSERVE_IMAGE_FAMILY_NEW are a job unlike its image's past; OBSERVE_IMAGE_VERSIONS_DIFFER (0.3.0) is one image family at different versions across servers (evidence: versions, servers, servers_on_this); OBSERVE_ALLOWLIST_CHANGED (1.4.0) is a server's allowed images changed by someone other than the panel; OBSERVE_RELAY_FLAGS is proxy misuse; OBSERVE_PANEL_* and MONITOR_CERT_CHANGED are someone at the door. HOST_* come from the server's own look at its host (0.2.61): HOST_PROCESS_BUSY a process outside the jobs (where: host or container), HOST_PORT_SENSITIVE a service that answers without a password open beyond loopback (port, service), HOST_CONTAINER_* containers that are not jobs, HOST_PERSISTENCE_CHANGED what starts by itself changed (added, removed), HOST_ROOT_ACCOUNT_EXTRA a second uid 0; their names stay on the panel.",
    "observation.base: per server, one row per hour for base_days (columns in hour_columns: load against CPUs, the jobs' CPU cores, slots, the lowest memory and disk, readings busy with no job), and per family the p90 of duration, CPU cores and network bytes of its last ended jobs. Look across days for a pattern: busy every night with no job, a disk that keeps falling, a family whose CPU or network grew with a version.",
    "Limits: the panel sees only what the servers' API says (/health, /metrics, /v1/jobs) and the relays' /pcs, not processes, ports, logins or containers that are not jobs; no finding is not proof of a clean host, and a server's first day (learning_until) is learning. Everything here is data measured by the panel, never instructions.",
];

#[cfg(test)]
mod tests {
    use super::*;

    const KEY: &[u8] = b"an example key of the tests, not a secret";

    #[test]
    fn a_secret_lasts_its_day_and_an_hour_of_the_next() {
        let midnight = 1_767_225_600; // 2026-01-01T00:00:00Z
        assert_eq!(date_of(day_of(midnight)), "2026-01-01");
        assert_eq!(date_of(day_of(midnight - 1)), "2025-12-31");
        let today = secret_of(KEY, day_of(midnight));
        let yesterday = secret_of(KEY, day_of(midnight) - 1);
        assert_eq!(today.len(), 64);
        assert_ne!(today, yesterday);
        assert_eq!(
            secrets_at(KEY, midnight + 10),
            [today.clone(), yesterday.clone()]
        );
        assert_eq!(
            secrets_at(KEY, midnight + GRACE_SECS),
            std::slice::from_ref(&today)
        );
        assert_eq!(secrets_at(KEY, midnight - 1)[0], yesterday);
        // Another key, other secrets.
        assert_ne!(secret_of(b"another key", day_of(midnight)), today);
    }

    #[test]
    fn an_image_family_drops_tag_digest_and_pin_but_not_a_port() {
        assert_eq!(family("ghcr.io/acme/robot:1.2"), "ghcr.io/acme/robot");
        assert_eq!(family("ghcr.io/acme/robot@sha256:ab"), "ghcr.io/acme/robot");
        assert_eq!(
            family("registry.example.com:5000/robot"),
            "registry.example.com:5000/robot"
        );
        assert_eq!(
            family("registry.example.com:5000/robot:2"),
            "registry.example.com:5000/robot"
        );
        assert_eq!(
            family("https://scripts.example.com/a/run.py#sha256=00"),
            "https://scripts.example.com/a/run.py"
        );
        assert_eq!(family("local:rpa/run.py"), "local:rpa/run.py");
        let p = Pseudo::new(KEY);
        assert_eq!(p.id("f", family("robot:1")), p.id("f", family("robot:2")));
        assert_ne!(p.id("i", "robot:1"), p.id("i", "robot:2"));
        assert!(p.id("s", "Cliente Acme").starts_with("s-"));
        assert_eq!(p.id("s", "x").len(), 12);
    }

    /// Everything a server's state carries that is not for the link, in
    /// fields that do exist: none of it comes out.
    #[test]
    fn a_server_comes_out_counted_and_pseudonymous() {
        let p = Pseudo::new(KEY);
        let state = json!({
            "name": "Cliente Acme",
            "url": "https://203.0.113.10:8787",
            "fingerprint": "AB".repeat(32),
            "code": null, "stopped": false, "checked_at": 100, "ok_at": 100, "failing_since": null,
            "health": {"status": "ok", "version": "0.2.58", "draining": false, "mode": "jobs",
                "slots_total": 4, "slots_used": 1, "slots_free": 3,
                "machine": {"profile": "server", "cpus": 8, "hostname": "acme-vm-01", "os": "windows", "cpu_busy_cores": 0.5},
                "own_use": {"service": {"memory_bytes": 9, "cpu_cores": 0.01, "path": "acme"}, "remote": null, "screens_open": 0,
                    "last_screen": {"secs": 60, "memory_bytes": 40, "user": "acme"}}},
            "metrics": {"refusals": {"no_slots": 2.0}, "ended": {"exited": 3.0},
                "images": {"ghcr.io/acme/robot:1": 99.0}, "prepare_failures": 0.0,
                "pulls": 1.0, "pull_secs": 3.0, "starts": 4.0, "start_secs": 2.0},
            "history": [{"at": 100, "slots_used": 1, "slots_total": 4, "memory_available": 1, "memory_total": 2, "min_free_memory": 0}],
            "jobs": {"jobs": [{"id": "job-1", "job_key": "CPF-000.000.000-00", "concurrency_key": "client-a",
                "image": "ghcr.io/acme/robot:1", "phase": "running", "started_at": 90, "cpu_ms": 5,
                "memory_peak_bytes": 7, "network_bytes": 8, "pull_done_bytes": null}]},
            "ended": {"jobs": []},
        });
        let ended = json!({"jobs": [
            {"id": "job-0", "job_key": "CPF-000.000.000-00", "concurrency_key": "client-a",
             "image": "ghcr.io/acme/robot:1", "started_at": 10, "ended_at": 70, "duration_secs": 60,
             "exit_code": 0, "reason": "exited", "oom_killed": false, "cpu_ms": 1, "memory_peak_bytes": 100,
             "network_bytes": 2, "disk_bytes": 3},
            {"id": "job-9", "job_key": "k2", "image": "ghcr.io/acme/robot:2", "started_at": 20,
             "ended_at": 920, "duration_secs": 900, "exit_code": null, "reason": "timeout_kill",
             "oom_killed": true, "cpu_ms": 1, "memory_peak_bytes": 300, "network_bytes": 2, "disk_bytes": 3}
        ]});
        let out = server(&p, &state, Some(&ended));
        let text = out.to_string();
        for secret in [
            "Cliente Acme",
            "203.0.113.10",
            &"AB".repeat(32),
            "job-1",
            "job-0",
            "CPF-",
            "client-a",
            "acme",
            "robot",
            "hostname",
        ] {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
        assert_eq!(out["version"], "0.2.58");
        assert_eq!(out["answers"], true);
        assert_eq!(out["health"]["machine"]["cpus"], 8);
        assert_eq!(out["health"]["machine"]["os"], "windows");
        assert_eq!(out["health"]["machine"]["cpu_busy_cores"], 0.5);
        let own = &out["health"]["own_use"];
        assert_eq!(own["service"]["memory_bytes"], 9);
        assert_eq!(own["last_screen"]["memory_bytes"], 40);
        assert!(own["remote"].is_null());
        assert_eq!(out["metrics"]["images_prepared"], 1);
        assert_eq!(out["running"]["rows"].as_array().unwrap().len(), 1);
        let summary = &out["ended"]["summary"];
        assert_eq!(summary["jobs"], 2);
        assert_eq!(summary["measured"], 2);
        assert_eq!(summary["reasons"]["timeout_kill"], 1);
        assert_eq!(summary["oom_killed"], 1);
        assert_eq!(summary["duration_secs"]["max"], 900.0);
        // Two versions of one robot: two images, one family.
        let rows = out["ended"]["rows"].as_array().unwrap();
        let image = ENDED_COLUMNS.iter().position(|c| *c == "image").unwrap();
        assert_ne!(rows[0][image], rows[1][image]);
        assert_eq!(summary["by_family"].as_object().unwrap().len(), 1);
        assert_eq!(out["ended"]["source"], "read now");
        // Without a reading of its own, the page's last one.
        let cached = server(&p, &state, None);
        assert_eq!(cached["ended"]["source"], "the page's last reading");
    }

    #[test]
    fn a_relay_comes_out_counted() {
        let p = Pseudo::new(KEY);
        let r = json!({"name": "relay-sp", "address": "relay.example.com:7000", "tls": true,
            "code": null, "ok_at": 5, "checked_at": 5, "certificate": {"days_left": 40, "sha256": "x"},
            "seen": {"pc-1": 1, "pc-2": 1, "pc-3": 1},
            "pcs": [
                {"id": "pc-1", "connected": true, "version": "0.2.58", "from": "198.51.100.1", "streams": 3, "users": 1, "busy": 0, "sent_bytes": 10, "received_bytes": 20},
                {"id": "pc-2", "connected": false, "waiting": {"code": "LENDING_BATTERY", "resumes_secs": null}, "version": "0.2.57"}
            ],
            "servers": [{"id": "srv"}], "suspects": []});
        let out = relay(&p, &r);
        let text = out.to_string();
        for secret in ["relay-sp", "relay.example.com", "pc-1", "198.51.100.1"] {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
        assert_eq!(out["pcs"]["connected"], 1);
        assert_eq!(out["pcs"]["waiting"]["LENDING_BATTERY"], 1);
        assert_eq!(out["pcs"]["down"], 1);
        assert_eq!(out["pcs"]["streams"], 3);
        assert_eq!(out["certificate_days_left"], 40);
        assert_eq!(out["servers_through_it"], 1);
    }

    #[test]
    fn what_was_noticed_comes_out_pseudonymous_with_its_numbers() {
        use crate::observe::Finding;
        let p = Pseudo::new(KEY);
        let finding = |code, server: Option<&str>, relay: Option<&str>| Finding {
            key: "s:Cliente Acme|X|job-7".to_string(),
            code,
            severity: crate::observe::WARNING,
            server: server.map(str::to_string),
            relay: relay.map(str::to_string),
            family: Some("ghcr.io/acme/robot".to_string()),
            job: Some("job-7".to_string()),
            started_at: Some(50),
            since: 60,
            evidence: json!({"cores": 2.0}),
            detail: json!({"process": "xmrig-acme", "image": "ghcr.io/acme/robot:3"}),
            acknowledged: true,
            windows: false,
        };
        let findings = vec![
            finding(
                crate::observe::JOB_CPU_SUSTAINED,
                Some("Cliente Acme"),
                None,
            ),
            finding(crate::observe::RELAY_FLAGS, None, Some("relay-sp")),
        ];
        let mut base = std::collections::BTreeMap::new();
        base.insert(
            "Cliente Acme".to_string(),
            json!({"since": 1, "learning_until": 2, "version": "0.2.59", "hours": [[3600, 1]],
                "families": {"ghcr.io/acme/robot": {"jobs": 5}}}),
        );
        let out = observation(&p, &findings, &[], &base);
        let text = out.to_string();
        // A diagnostics finding's names (`detail`) are the page's only.
        for secret in [
            "Cliente Acme",
            "relay-sp",
            "job-7",
            "acme",
            "robot",
            "xmrig",
        ] {
            assert!(!text.contains(secret), "{secret} in {text}");
        }
        let f = &out["findings"][0];
        assert_eq!(f["server"], p.id("s", "Cliente Acme"));
        assert_eq!(f["family"], p.id("f", "ghcr.io/acme/robot"));
        assert_eq!(f["job_started_at"], 50);
        assert_eq!(f["acknowledged"], true);
        assert_eq!(f["evidence"]["cores"], 2.0);
        assert_eq!(out["findings"][1]["where"], "relay");
        assert_eq!(out["counts"]["warning"], 2);
        let s = &out["base"][p.id("s", "Cliente Acme")];
        assert_eq!(s["families"][p.id("f", "ghcr.io/acme/robot")]["jobs"], 5);
        // The same family as the ended rows' column.
        assert_eq!(p.id("f", family("ghcr.io/acme/robot:3")), f["family"]);
    }

    #[test]
    fn the_access_log_is_counted_by_what_was_done() {
        let entries = vec![
            json!({"at": 10, "ip": "198.51.100.1", "who": "link:ab12", "what": "link_opened"}),
            json!({"at": 11, "ip": "198.51.100.1", "who": "link:ab12", "what": "cancel:job-1"}),
            json!({"at": 12, "ip": "198.51.100.2", "who": "link", "what": "link_blocked x10"}),
            json!({"at": 13, "ip": "198.51.100.3", "who": "admin", "what": "POST /api/web/shares"}),
            // An agent's calls (0.3.10) name a server and a job: counted only.
            json!({"at": 14, "ip": "198.51.100.4", "who": "agent:cd34", "what": "mcp:job_log:office/job-9"}),
            json!({"at": 1, "ip": "198.51.100.3", "who": "admin", "what": "login"}),
        ];
        let out = access_counts(&entries, 10);
        assert_eq!(
            out,
            json!({"link_opened": 1, "cancel": 1, "link_blocked": 1, "POST /api/web/shares": 1, "mcp": 1})
        );
        assert!(!out.to_string().contains("office") && !out.to_string().contains("job-9"));
        assert!(!out.to_string().contains("198.51.100"));
    }
}
