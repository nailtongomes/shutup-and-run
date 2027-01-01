//! What the monitor notices in what it already reads (0.2.59): CPU its jobs
//! do not explain, a disk running out, a job far from what its image usually
//! takes, an image never seen before, a restart, a new version, a relay's
//! flags. Advice for a person or an AI to look at, never an action: nothing
//! here stops, suspends, pauses or retries anything.
//!
//! It reads the monitor's own state (`Monitor::state`), the same JSON the
//! page gets, every `monitor::POLL_SECS`. It keeps `observe.json` next to
//! `monitor.json` (mode 600): per server, one line per hour for `BASE_DAYS`
//! days and what each image family's last jobs took, and the findings the
//! person acknowledged. Numbers, codes, versions and image families in
//! `evidence`: never a log line or anything else a job or a host wrote. A
//! server's own diagnostics of its host (`src/diagnostics.rs`, 0.2.61) add
//! their findings, with the names they hold (a process, an image, a unit:
//! short, through `diagnostics::clean`) kept apart in `detail`, which the
//! page shows and the analysis link never carries.

use serde::{Deserialize, Serialize};
use serde_json::{json, Map, Value};
use std::collections::{BTreeMap, BTreeSet, HashMap, VecDeque};
use std::path::{Path, PathBuf};

pub const FILE: &str = "observe.json";

// The codes. A hint for each in `src/hints.rs`, a row in docs/FOR-AGENTS.md.
pub const HOST_BUSY_WITHOUT_JOBS: &str = "OBSERVE_HOST_BUSY_WITHOUT_JOBS";
pub const HOST_LOAD_ABOVE_JOBS: &str = "OBSERVE_HOST_LOAD_ABOVE_JOBS";
pub const DISK_RUNNING_OUT: &str = "OBSERVE_DISK_RUNNING_OUT";
pub const JOB_CPU_SUSTAINED: &str = "OBSERVE_JOB_CPU_SUSTAINED";
pub const JOB_OVERRUNNING: &str = "OBSERVE_JOB_OVERRUNNING";
/// 0.4.1: a script that printed, and then nothing for `SILENT_SECS`.
pub const JOB_SILENT: &str = "OBSERVE_JOB_SILENT";
pub const JOB_NETWORK_UNUSUAL: &str = "OBSERVE_JOB_NETWORK_UNUSUAL";
pub const IMAGE_FAMILY_NEW: &str = "OBSERVE_IMAGE_FAMILY_NEW";
/// 1.4.0: the server's allowlist is another, and not by this panel.
pub const ALLOWLIST_CHANGED: &str = "OBSERVE_ALLOWLIST_CHANGED";
pub const IMAGE_VERSIONS_DIFFER: &str = "OBSERVE_IMAGE_VERSIONS_DIFFER";
pub const SERVER_RESTARTED: &str = "OBSERVE_SERVER_RESTARTED";
pub const VERSION_CHANGED: &str = "OBSERVE_VERSION_CHANGED";
pub const RELAY_FLAGS: &str = "OBSERVE_RELAY_FLAGS";
pub const PC_PUBLIC_JOINED: &str = "OBSERVE_PC_PUBLIC_JOINED";
pub const PANEL_WRONG_TRIES: &str = "OBSERVE_PANEL_WRONG_TRIES";
pub const PANEL_NEW_ADDRESS: &str = "OBSERVE_PANEL_NEW_ADDRESS";
/// Signs of life (`crate::beats`, 0.2.65): a script not heard for many of
/// its usual intervals, a few of them, or whose last sign said it failed.
pub const BEAT_SILENT: &str = "OBSERVE_BEAT_SILENT";
pub const BEAT_LATE: &str = "OBSERVE_BEAT_LATE";
pub const BEAT_FAILED: &str = "OBSERVE_BEAT_FAILED";

pub const CRITICAL: &str = "critical";
pub const WARNING: &str = "warning";
pub const NOTICE: &str = "notice";

/// Days of hourly lines kept per server.
pub const BASE_DAYS: i64 = 7;
/// Readings kept in memory per server, for what "sustained" means.
const WINDOW_SECS: i64 = 30 * 60;
/// How long CPU must stay unexplained, or a job's CPU high.
pub const SUSTAINED_SECS: i64 = 10 * 60;
/// Unexplained load over the CPUs, and at least `BUSY_MIN_LOAD`.
const BUSY_RATIO: f64 = 0.5;
const BUSY_MIN_LOAD: f64 = 1.0;
/// A server's first day: what is "new" is only said after it.
pub const LEARNING_SECS: i64 = 86_400;
/// How long a new family, a version change or a restart stays said.
const NEW_FAMILY_SECS: i64 = 86_400;
const VERSION_SECS: i64 = 86_400;
const ALLOWLIST_SECS: i64 = 86_400;
const RESTART_SECS: i64 = 3_600;
/// 0.3.15: a new version, and its restart, this long after the update was
/// asked on this monitor are what the person asked for.
const UPDATE_SECS: i64 = 20 * 60;
/// 0.3.0: a family's image counts on a server while it ran there in this,
/// and two versions are said once they have lasted this (an update goes
/// server by server).
const IMAGE_SEEN_SECS: i64 = 86_400;
const VERSIONS_DIFFER_SECS: i64 = 30 * 60;
/// Ended jobs kept per family, the fewest to compare with, families kept.
const FAMILY_SAMPLES: usize = 50;
const FAMILY_MIN: usize = 5;
const MAX_FAMILIES: usize = 100;
/// A job compared with its family's p90: these many times, and at least.
const CPU_TIMES: f64 = 2.0;
const CPU_MIN_CORES: f64 = 0.5;
const DURATION_TIMES: f64 = 3.0;
const DURATION_MIN_EXTRA: f64 = 600.0;
/// A script that prints is expected to print again within this.
const SILENT_SECS: i64 = 15 * 60;
const NETWORK_TIMES: f64 = 5.0;
const NETWORK_MIN_BYTES: f64 = 100.0 * 1024.0 * 1024.0;
/// The disk: hours looked back, the most hours left to say it, the least fall.
const DISK_LOOKBACK_HOURS: i64 = 6;
const DISK_MIN_HOURS: f64 = 2.0;
const DISK_ETA_HOURS: f64 = 24.0;
const DISK_MIN_FALL: f64 = 1024.0 * 1024.0 * 1024.0;
/// A server or relay that fails this long is a finding.
const FAILING_SECS: i64 = 5 * 60;
const MAX_ACKS: usize = 500;
/// The relay's flags this reads; any other word is not passed on.
const RELAY_FLAG_NAMES: [&str; 3] = ["mail_ports", "unusual_ports", "many_users"];
/// The access log: wrong tries in 24 hours that make a finding.
pub const PANEL_WRONG_MIN: usize = 10;
/// The columns of a base's hourly lines.
pub const HOUR_COLUMNS: [&str; 11] = [
    "hour",
    "readings",
    "load_avg",
    "load_max",
    "jobs_cores_avg",
    "slots_used_avg",
    "slots_total",
    "memory_available_min_bytes",
    "memory_total_bytes",
    "disk_free_min_bytes",
    "busy_without_jobs_readings",
];

/// One thing noticed. `evidence` holds numbers (and the relay's flag names).
#[derive(Clone, Debug, Serialize)]
pub struct Finding {
    pub key: String,
    pub code: &'static str,
    pub severity: &'static str,
    pub server: Option<String>,
    pub relay: Option<String>,
    /// An image without its tag (`analysis::family`).
    pub family: Option<String>,
    /// For the page's own view only: the analysis link drops it.
    pub job: Option<String>,
    pub started_at: Option<i64>,
    pub since: i64,
    pub evidence: Value,
    /// Names from a server's diagnostics, for the page only.
    #[serde(skip_serializing_if = "Value::is_null")]
    pub detail: Value,
    pub acknowledged: bool,
    /// Its server is a Windows one: its next step is another (0.3.15).
    #[serde(skip)]
    pub windows: bool,
}

impl Finding {
    pub fn hint(&self, lang: crate::hints::Lang) -> &'static str {
        crate::hints::hint_on(self.windows, self.code, lang)
    }
}

/// What a rule found in one reading, before `delay` says it.
struct Candidate {
    finding: Finding,
    /// Said once it has held this long.
    delay: i64,
    /// Since this time, kept elsewhere (a version change, a new family).
    at: Option<i64>,
}

fn candidate(code: &'static str, severity: &'static str, evidence: Value) -> Candidate {
    Candidate {
        finding: Finding {
            key: String::new(),
            code,
            severity,
            server: None,
            relay: None,
            family: None,
            job: None,
            started_at: None,
            since: 0,
            evidence,
            detail: Value::Null,
            acknowledged: false,
            windows: false,
        },
        delay: 0,
        at: None,
    }
}

impl Candidate {
    fn on_server(mut self, name: &str, subject: &str) -> Self {
        self.finding.server = Some(name.to_string());
        self.finding.key = format!("s:{name}|{}|{subject}", self.finding.code);
        self
    }
    fn on_relay(mut self, name: &str) -> Self {
        self.finding.relay = Some(name.to_string());
        self.finding.key = format!("r:{name}|{}|", self.finding.code);
        self
    }
    fn family(mut self, family: &str) -> Self {
        self.finding.family = Some(family.to_string());
        self
    }
    fn job(mut self, id: &str, started_at: Option<i64>) -> Self {
        self.finding.job = Some(id.to_string());
        self.finding.started_at = started_at;
        self
    }
    fn detail(mut self, detail: Value) -> Self {
        self.finding.detail = detail;
        self
    }
    fn after(mut self, secs: i64) -> Self {
        self.delay = secs;
        self
    }
    fn since(mut self, at: i64) -> Self {
        self.at = Some(at);
        self
    }
}

// ---------------------------------------------------------------------------
// What is kept

#[derive(Clone, Debug, Default, Serialize, Deserialize, PartialEq)]
#[serde(default)]
struct Hour {
    at: i64,
    n: u32,
    load_n: u32,
    load_sum: f64,
    load_max: f64,
    cores_n: u32,
    cores_sum: f64,
    slots_used_sum: u64,
    slots_total: u64,
    memory_available_min: Option<u64>,
    memory_total: u64,
    disk_free_min: Option<u64>,
    busy_idle: u32,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Family {
    first_seen: i64,
    last_seen: i64,
    duration_secs: VecDeque<f64>,
    cpu_cores: VecDeque<f64>,
    network_bytes: VecDeque<f64>,
    /// 0.3.0: the full image (its tag or digest) of its newest job, for
    /// `OBSERVE_IMAGE_VERSIONS_DIFFER`. On the page only.
    image: Option<String>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct KeptServer {
    /// The first reading this file has of it.
    since: i64,
    version: Option<String>,
    /// The version before the last change, and when it changed.
    previous_version: Option<String>,
    version_changed_at: Option<i64>,
    /// When this monitor asked it to update itself (0.3.15).
    update_asked_at: Option<i64>,
    /// Its allowlist as last read (`permits::tag`), those this panel left
    /// there since, and when it became one of nobody's here (1.4.0).
    allowlist: Option<String>,
    allowlist_set: Vec<String>,
    allowlist_changed_at: Option<i64>,
    hours: Vec<Hour>,
    families: BTreeMap<String, Family>,
    /// The newest `ended_at` already taken into the families.
    ended_through: i64,
    /// The host's diagnostics: what starts again by itself as last read,
    /// what changed in it and when, and the kernel's OOM kills.
    diagnosed_at: i64,
    persistence: Option<BTreeSet<String>>,
    persistence_changes: Vec<String>,
    persistence_changed_at: Option<i64>,
    oom_kills: Option<u64>,
    oom_new: u64,
    oom_at: Option<i64>,
}

#[derive(Clone, Debug, Default, Serialize, Deserialize)]
#[serde(default)]
struct Kept {
    servers: BTreeMap<String, KeptServer>,
    /// A finding's key and the `since` it had when the person acknowledged it.
    acks: BTreeMap<String, i64>,
}

/// One reading of a server, in memory only.
#[derive(Clone, Debug)]
struct Sample {
    at: i64,
    load: Option<f64>,
    cpus: f64,
    /// Jobs listed as running in this reading.
    jobs: usize,
    /// CPU milliseconds the listed jobs used since the reading before, when
    /// every one of them says it.
    jobs_cpu_ms: Option<f64>,
}

#[derive(Default)]
struct Live {
    samples: VecDeque<Sample>,
    /// Each running job's CPU readings, for its own rate.
    jobs_cpu: HashMap<String, VecDeque<(i64, f64)>>,
    counters: Option<(f64, f64)>,
    restarted_at: Option<i64>,
}

pub struct Observer {
    dir: PathBuf,
    kept: Kept,
    live: HashMap<String, Live>,
    /// When each candidate was first seen, while it holds.
    first: HashMap<String, i64>,
    findings: Vec<Finding>,
}

fn read_kept(dir: &Path) -> Kept {
    std::fs::read(dir.join(FILE))
        .ok()
        .and_then(|bytes| serde_json::from_slice::<Kept>(&bytes).ok())
        .unwrap_or_default()
}

fn p90(values: &VecDeque<f64>) -> Option<f64> {
    if values.len() < FAMILY_MIN {
        return None;
    }
    let mut v: Vec<f64> = values.iter().copied().collect();
    v.sort_by(f64::total_cmp);
    Some(v[((v.len() - 1) as f64 * 0.9).round() as usize])
}

fn push_capped(values: &mut VecDeque<f64>, value: f64) {
    values.push_back(value);
    while values.len() > FAMILY_SAMPLES {
        values.pop_front();
    }
}

fn round(value: f64, places: i32) -> f64 {
    let f = 10f64.powi(places);
    (value * f).round() / f
}

impl Observer {
    /// Reads `observe.json`; one that does not read starts over, since all
    /// it holds is learned again.
    pub fn open(dir: &Path) -> Observer {
        Observer {
            dir: dir.to_path_buf(),
            kept: read_kept(dir),
            live: HashMap::new(),
            first: HashMap::new(),
            findings: Vec::new(),
        }
    }

    fn save(&self) -> Result<(), String> {
        let text = serde_json::to_string(&self.kept).map_err(|e| e.to_string())? + "\n";
        crate::monitor::write_private(&self.dir, FILE, &text)
    }

    /// One pass over the monitor's state. Returns lines for the log: each
    /// finding said for the first time, and the ones that ended.
    pub fn tick(&mut self, state: &Value, now: i64) -> Vec<String> {
        let mut dirty = false;
        let mut candidates = Vec::new();
        let servers: Vec<&Value> = state["servers"].as_array().into_iter().flatten().collect();
        let names: BTreeSet<String> = servers
            .iter()
            .filter_map(|s| s["name"].as_str().map(str::to_string))
            .collect();
        for s in &servers {
            dirty |= self.server(s, now, &mut candidates);
        }
        for r in state["relays"].as_array().into_iter().flatten() {
            relay(r, &mut candidates);
        }
        versions_differ(&self.kept.servers, now, &mut candidates);
        // A server taken off the list takes its base with it.
        let before = self.kept.servers.len();
        self.kept.servers.retain(|name, _| names.contains(name));
        self.live.retain(|name, _| names.contains(name));
        dirty |= before != self.kept.servers.len();

        let mut lines = Vec::new();
        let keys: BTreeSet<String> = candidates.iter().map(|c| c.finding.key.clone()).collect();
        self.first.retain(|key, _| keys.contains(key));
        let was: BTreeSet<String> = self.findings.iter().map(|f| f.key.clone()).collect();
        let mut findings = Vec::new();
        for c in candidates {
            let first = *self.first.entry(c.finding.key.clone()).or_insert(now);
            if c.at.is_none() && now - first < c.delay {
                continue;
            }
            let mut f = c.finding;
            f.since = c.at.unwrap_or(first);
            f.acknowledged = self.kept.acks.get(&f.key) == Some(&f.since);
            if !was.contains(&f.key) {
                lines.push(format!("observe: {} {}", f.code, where_of(&f)));
            }
            findings.push(f);
        }
        let now_keys: BTreeSet<&str> = findings.iter().map(|f| f.key.as_str()).collect();
        for key in was.iter().filter(|k| !now_keys.contains(k.as_str())) {
            lines.push(format!("observe: ended {key}"));
        }
        // An acknowledgement lasts while its finding does.
        let acks = self.kept.acks.len();
        self.kept.acks.retain(|key, _| keys.contains(key));
        dirty |= acks != self.kept.acks.len();
        findings.sort_by(|a, b| {
            rank(a.severity)
                .cmp(&rank(b.severity))
                .then(a.key.cmp(&b.key))
        });
        let windows: BTreeSet<&str> = servers
            .iter()
            .filter(|s| s["health"]["machine"]["os"] == "windows")
            .filter_map(|s| s["name"].as_str())
            .collect();
        for f in &mut findings {
            f.windows = f.server.as_deref().is_some_and(|s| windows.contains(s));
        }
        self.findings = findings;
        if dirty {
            if let Err(e) = self.save() {
                lines.push(format!("observe: keeping {FILE}: {e}"));
            }
        }
        lines
    }

    /// One server's reading. True when the kept file changed in a way worth
    /// writing now (an hour closed, a family, a version).
    fn server(&mut self, s: &Value, now: i64, out: &mut Vec<Candidate>) -> bool {
        let Some(name) = s["name"].as_str() else {
            return false;
        };
        let mut dirty = false;
        // Why the monitor cannot read it, when it lasts.
        if let Some(code) = s["code"].as_str() {
            let (severity, delay) = match code {
                crate::monitor::CERT_CHANGED => (CRITICAL, 0),
                crate::monitor::TOKEN_REJECTED | crate::monitor::BANNED => (WARNING, 0),
                crate::monitor::UNREACHABLE => (WARNING, FAILING_SECS),
                _ => (NOTICE, FAILING_SECS),
            };
            let code = static_code(code);
            let failing = s["failing_since"].as_i64();
            let c = candidate(code, severity, json!({"failing_since": failing}))
                .on_server(name, "")
                .after(delay);
            out.push(c);
            return false;
        }
        let health = &s["health"];
        if !health.is_object() || s["checked_at"].as_i64() != s["ok_at"].as_i64() {
            return false;
        }
        let kept = self
            .kept
            .servers
            .entry(name.to_string())
            .or_insert_with(|| {
                dirty = true;
                KeptServer {
                    since: now,
                    ..KeptServer::default()
                }
            });
        let live = self.live.entry(name.to_string()).or_default();
        let machine = &health["machine"];
        let jobs: Vec<&Value> = s["jobs"]["jobs"].as_array().into_iter().flatten().collect();

        // The jobs' CPU since the reading before.
        let previous_at = live.samples.back().map(|p| p.at);
        let mut cpu_ms = Some(0.0);
        let mut seen_now = BTreeSet::new();
        for job in &jobs {
            let Some(id) = job["id"].as_str() else {
                continue;
            };
            seen_now.insert(id.to_string());
            let Some(cpu) = job["cpu_ms"].as_f64() else {
                // Starting, or a server before 0.2.33: not known.
                if job["phase"] != "starting" {
                    cpu_ms = None;
                }
                continue;
            };
            let history = live.jobs_cpu.entry(id.to_string()).or_default();
            match (history.back(), previous_at) {
                (Some(&(_, before)), _) => {
                    cpu_ms = cpu_ms.map(|sum| sum + (cpu - before).max(0.0));
                }
                // New since the reading before: all its CPU is in between.
                (None, Some(at)) if job["started_at"].as_i64().is_some_and(|t| t >= at) => {
                    cpu_ms = cpu_ms.map(|sum| sum + cpu);
                }
                _ => cpu_ms = None,
            }
            history.push_back((now, cpu));
            while history
                .front()
                .is_some_and(|(at, _)| *at < now - WINDOW_SECS)
            {
                history.pop_front();
            }
        }
        live.jobs_cpu.retain(|id, _| seen_now.contains(id));
        if previous_at.is_none() {
            cpu_ms = None;
        }
        let sample = Sample {
            at: now,
            load: machine["load1"].as_f64(),
            cpus: machine["cpus"].as_f64().unwrap_or(0.0),
            jobs: jobs.len(),
            jobs_cpu_ms: cpu_ms,
        };
        live.samples.push_back(sample.clone());
        while live
            .samples
            .front()
            .is_some_and(|p| p.at < now - WINDOW_SECS)
        {
            live.samples.pop_front();
        }

        // The hour's line.
        let busy_now = sample.jobs == 0 && sample.load.is_some_and(|l| busy(l, sample.cpus));
        let hour_at = now - now.rem_euclid(3600);
        if kept.hours.last().is_none_or(|h| h.at != hour_at) {
            kept.hours.push(Hour {
                at: hour_at,
                ..Hour::default()
            });
            let oldest = hour_at - BASE_DAYS * 86_400;
            kept.hours.retain(|h| h.at > oldest);
            dirty = true;
        }
        let hour = kept.hours.last_mut().expect("an hour");
        hour.n += 1;
        if let Some(load) = sample.load {
            hour.load_n += 1;
            hour.load_sum += load;
            hour.load_max = hour.load_max.max(load);
        }
        if let (Some(ms), Some(at)) = (sample.jobs_cpu_ms, previous_at) {
            if now > at {
                hour.cores_n += 1;
                hour.cores_sum += ms / 1000.0 / (now - at) as f64;
            }
        }
        let n = |v: &Value, key: &str| v[key].as_u64();
        hour.slots_used_sum += n(health, "slots_used").unwrap_or(0);
        hour.slots_total = n(health, "slots_total").unwrap_or(hour.slots_total);
        if let Some(m) = n(machine, "memory_available_bytes") {
            hour.memory_available_min = Some(hour.memory_available_min.map_or(m, |x| x.min(m)));
        }
        hour.memory_total = n(machine, "memory_total_bytes").unwrap_or(hour.memory_total);
        if let Some(d) = n(machine, "disk_free_bytes") {
            hour.disk_free_min = Some(hour.disk_free_min.map_or(d, |x| x.min(d)));
        }
        hour.busy_idle += u32::from(busy_now);

        // A version, and a restart: the counters of /metrics start over.
        let asked = kept
            .update_asked_at
            .is_some_and(|at| now - at < UPDATE_SECS);
        if let Some(version) = health["version"].as_str() {
            if kept.version.as_deref() != Some(version) {
                if asked {
                    kept.version_changed_at = None;
                } else if kept.version.is_some() {
                    kept.previous_version = kept.version.clone();
                    kept.version_changed_at = Some(now);
                }
                kept.version = Some(version.to_string());
                dirty = true;
            }
        }
        // The allowlist. A reading that left before this panel's change shows
        // the list of before, which is no news either.
        if let Some(tag) = health["allowlist_tag"].as_str() {
            if kept.allowlist.as_deref() != Some(tag) {
                if let Some(at) = kept.allowlist_set.iter().position(|t| t == tag) {
                    kept.allowlist_set.drain(..=at);
                } else if kept.allowlist.is_some() {
                    kept.allowlist_changed_at = Some(now);
                }
                kept.allowlist = Some(tag.to_string());
                dirty = true;
            }
        }
        let counters = (
            s["metrics"]["starts"].as_f64().unwrap_or(0.0),
            s["metrics"]["pulls"].as_f64().unwrap_or(0.0),
        );
        if let Some(before) = live.counters {
            if !asked && (counters.0 < before.0 || counters.1 < before.1) {
                live.restarted_at = Some(now);
            }
        }
        live.counters = Some(counters);

        // Families: what ended since the last pass, and what runs now.
        let mut ended: Vec<&Value> = s["ended"]["jobs"]
            .as_array()
            .into_iter()
            .flatten()
            .collect();
        ended.sort_by_key(|j| j["ended_at"].as_i64().unwrap_or(0));
        let learning = now - kept.since < LEARNING_SECS;
        for job in ended {
            let at = job["ended_at"].as_i64().unwrap_or(0);
            if at <= kept.ended_through {
                continue;
            }
            kept.ended_through = at;
            let Some(image) = job["image"].as_str() else {
                continue;
            };
            let family = remember(kept, image, now);
            let duration = job["duration_secs"].as_f64().filter(|d| *d > 0.0);
            if let Some(d) = duration {
                push_capped(&mut family.duration_secs, d);
                if let Some(cpu) = job["cpu_ms"].as_f64() {
                    push_capped(&mut family.cpu_cores, cpu / 1000.0 / d);
                }
            }
            if let Some(bytes) = job["network_bytes"].as_f64() {
                push_capped(&mut family.network_bytes, bytes);
            }
            dirty = true;
        }
        for job in &jobs {
            if let Some(image) = job["image"].as_str() {
                let known = kept.families.contains_key(crate::analysis::family(image));
                remember(kept, image, now);
                dirty |= !known;
            }
        }

        // The rules.
        if let Some(c) = cpu_not_ours(name, &live.samples, now) {
            out.push(c);
        }
        if let Some(c) = disk(name, &kept.hours, machine, now) {
            out.push(c);
        }
        for job in &jobs {
            job_rules(name, job, kept, live, now, out);
        }
        // 0.4.1: a Windows server that a restart, or sleep, would take away.
        let said = health["windows_attention"].as_array();
        for code in crate::ready::CODES {
            if said.is_some_and(|said| said.iter().any(|c| c == code)) {
                let severity = if code == crate::ready::SLEEPS {
                    WARNING
                } else {
                    NOTICE
                };
                out.push(candidate(code, severity, json!({})).on_server(name, ""));
            }
        }
        if !learning {
            for (family, f) in &kept.families {
                if f.first_seen > kept.since + LEARNING_SECS - 1
                    && now - f.first_seen < NEW_FAMILY_SECS
                {
                    out.push(
                        candidate(IMAGE_FAMILY_NEW, NOTICE, json!({}))
                            .on_server(name, family)
                            .family(family)
                            .since(f.first_seen),
                    );
                }
            }
        }
        if let Some(at) = live.restarted_at.filter(|at| now - at < RESTART_SECS) {
            out.push(
                candidate(SERVER_RESTARTED, NOTICE, json!({}))
                    .on_server(name, "")
                    .since(at),
            );
        }
        dirty |= host(name, &s["diagnostics"], kept, now, out);
        if let Some(at) = kept
            .allowlist_changed_at
            .filter(|at| now - at < ALLOWLIST_SECS)
        {
            out.push(
                candidate(ALLOWLIST_CHANGED, WARNING, json!({}))
                    .on_server(name, "")
                    .since(at),
            );
        }
        if let Some(at) = kept.version_changed_at.filter(|at| now - at < VERSION_SECS) {
            out.push(
                candidate(
                    VERSION_CHANGED,
                    NOTICE,
                    json!({"from": kept.previous_version, "to": kept.version}),
                )
                .on_server(name, "")
                .since(at),
            );
        }
        dirty
    }

    /// The findings as the page shows them, with each one's next step.
    pub fn view(&self, lang: crate::hints::Lang) -> Value {
        let findings: Vec<Value> = self
            .findings
            .iter()
            .map(|f| {
                let mut v = serde_json::to_value(f).unwrap_or_default();
                v["hint"] = json!(f.hint(lang));
                v
            })
            .collect();
        let learning: Map<String, Value> = self
            .kept
            .servers
            .iter()
            .map(|(name, k)| (name.clone(), json!(k.since + LEARNING_SECS)))
            .collect();
        json!({
            "findings": findings,
            "learning_until": learning,
            "base_days": BASE_DAYS,
        })
    }

    /// The findings, for the analysis link.
    pub fn findings(&self) -> &[Finding] {
        &self.findings
    }

    /// Each server's hourly lines, oldest first, as rows of `HOUR_COLUMNS`,
    /// with the families it knows and what their jobs usually take.
    pub fn base(&self) -> BTreeMap<String, Value> {
        self.kept
            .servers
            .iter()
            .map(|(name, k)| {
                let rows: Vec<Value> = k.hours.iter().map(hour_row).collect();
                let families: Map<String, Value> = k
                    .families
                    .iter()
                    .map(|(family, f)| {
                        (
                            family.clone(),
                            json!({
                                "first_seen": f.first_seen,
                                "last_seen": f.last_seen,
                                "jobs": f.duration_secs.len(),
                                "duration_secs_p90": p90(&f.duration_secs),
                                "cpu_cores_p90": p90(&f.cpu_cores).map(|v| round(v, 3)),
                                "network_bytes_p90": p90(&f.network_bytes),
                            }),
                        )
                    })
                    .collect();
                (
                    name.clone(),
                    json!({
                        "since": k.since,
                        "learning_until": k.since + LEARNING_SECS,
                        "version": k.version,
                        "hours": rows,
                        "families": families,
                    }),
                )
            })
            .collect()
    }

    /// The person asked a server to update itself here, and it began.
    pub fn update_asked(&mut self, server: &str, now: i64) {
        if let Some(kept) = self.kept.servers.get_mut(server) {
            kept.update_asked_at = Some(now);
            if let Err(e) = self.save() {
                tracing::warn!("{e}");
            }
        }
    }

    /// This panel changed a server's allowlist, and what it is now.
    pub fn allowlist_set(&mut self, server: &str, tag: &str, now: i64) {
        let Some(kept) = self.kept.servers.get_mut(server) else {
            return;
        };
        if kept.allowlist.as_deref() == Some(tag) {
            // A reading was faster than the answer: its news is this change.
            let just = kept.allowlist_changed_at.filter(|at| now - at < 60);
            if just.is_none() {
                return;
            }
            kept.allowlist_changed_at = None;
        } else {
            kept.allowlist_set.push(tag.to_string());
            let extra = kept.allowlist_set.len().saturating_sub(20);
            kept.allowlist_set.drain(..extra);
        }
        if let Err(e) = self.save() {
            tracing::warn!("{e}");
        }
    }

    /// The person says a finding is known: it shows as acknowledged until
    /// it ends; one that comes back later is new.
    pub fn acknowledge(&mut self, key: &str) -> Result<(), String> {
        let Some(f) = self.findings.iter_mut().find(|f| f.key == key) else {
            return Err("that finding is no longer there".to_string());
        };
        f.acknowledged = true;
        self.kept.acks.insert(key.to_string(), f.since);
        self.cap_and_save()
    }

    /// Every open finding of one server at once (0.3.0), for a noise the
    /// person knows; never a critical one, which is acknowledged one by
    /// one. How many it acknowledged.
    pub fn acknowledge_server(&mut self, server: &str) -> Result<usize, String> {
        let mut done = 0;
        for f in self.findings.iter_mut().filter(|f| {
            f.server.as_deref() == Some(server) && !f.acknowledged && f.severity != CRITICAL
        }) {
            f.acknowledged = true;
            self.kept.acks.insert(f.key.clone(), f.since);
            done += 1;
        }
        if done == 0 {
            return Err("no open finding of that server to acknowledge".to_string());
        }
        self.cap_and_save().map(|()| done)
    }

    fn cap_and_save(&mut self) -> Result<(), String> {
        while self.kept.acks.len() > MAX_ACKS {
            let oldest = self
                .kept
                .acks
                .iter()
                .min_by_key(|(_, at)| **at)
                .map(|(k, _)| k.clone());
            match oldest {
                Some(k) => self.kept.acks.remove(&k),
                None => break,
            };
        }
        self.save()
    }
}

/// A server's diagnostics of its host: its findings as they are (the busy
/// process only once it held `SUSTAINED_SECS`), and against what this file
/// kept, what starts again by itself that changed and new OOM kills.
fn host(name: &str, d: &Value, kept: &mut KeptServer, now: i64, out: &mut Vec<Candidate>) -> bool {
    use crate::diagnostics as diag;
    if !d.is_object() || d["supported"] != true {
        return false;
    }
    for f in d["findings"].as_array().into_iter().flatten() {
        let Some(code) = diag::CODES
            .into_iter()
            .find(|c| f["code"].as_str() == Some(*c))
        else {
            continue;
        };
        let severity = match f["severity"].as_str() {
            Some(diag::CRITICAL) => CRITICAL,
            Some(diag::WARNING) => WARNING,
            _ => NOTICE,
        };
        let subject = diag::clean(f["subject"].as_str().unwrap_or(""));
        let delay = if code == diag::PROCESS_BUSY {
            SUSTAINED_SECS
        } else {
            0
        };
        out.push(
            candidate(code, severity, f["evidence"].clone())
                .on_server(name, &subject)
                .detail(f["detail"].clone())
                .after(delay),
        );
    }
    let mut dirty = false;
    let at = d["collected_at"].as_i64().unwrap_or(0);
    if at > kept.diagnosed_at {
        kept.diagnosed_at = at;
        dirty = true;
        let truncated = d["persistence"]["count"].as_u64()
            > Some(d["persistence"]["entries"].as_array().map_or(0, Vec::len) as u64);
        let entries: Option<BTreeSet<String>> = d["persistence"]["entries"]
            .as_array()
            .filter(|_| !truncated)
            .map(|list| {
                list.iter()
                    .filter_map(Value::as_str)
                    .map(diag::clean_entry)
                    .collect()
            });
        if let Some(now_set) = entries {
            if let Some(before) = &kept.persistence {
                let mut changes: Vec<String> = now_set
                    .difference(before)
                    .map(|e| format!("+{e}"))
                    .chain(before.difference(&now_set).map(|e| format!("-{e}")))
                    .collect();
                if !changes.is_empty() {
                    changes.truncate(30);
                    kept.persistence_changes = changes;
                    kept.persistence_changed_at = Some(now);
                }
            }
            kept.persistence = Some(now_set);
        }
        if let Some(kills) = d["memory"]["oom_kills"].as_u64() {
            if let Some(before) = kept.oom_kills.filter(|b| kills > *b) {
                kept.oom_new = kills - before;
                kept.oom_at = Some(now);
            }
            kept.oom_kills = Some(kills);
        }
    }
    if let Some(at) = kept
        .persistence_changed_at
        .filter(|at| now - at < VERSION_SECS)
    {
        let added = kept
            .persistence_changes
            .iter()
            .filter(|c| c.starts_with('+'))
            .count();
        out.push(
            candidate(
                diag::PERSISTENCE_CHANGED,
                WARNING,
                json!({"added": added, "removed": kept.persistence_changes.len() - added}),
            )
            .on_server(name, "")
            .detail(json!({"changes": kept.persistence_changes}))
            .since(at),
        );
    }
    if let Some(at) = kept.oom_at.filter(|at| now - at < RESTART_SECS) {
        out.push(
            candidate(diag::OOM_KILLS, WARNING, json!({"kills": kept.oom_new}))
                .on_server(name, "")
                .since(at),
        );
    }
    dirty
}

fn rank(severity: &str) -> u8 {
    match severity {
        CRITICAL => 0,
        WARNING => 1,
        _ => 2,
    }
}

fn where_of(f: &Finding) -> String {
    let place = f
        .server
        .as_deref()
        .map(|s| format!("server {s}"))
        .or_else(|| f.relay.as_deref().map(|r| format!("relay {r}")))
        .unwrap_or_default();
    match (&f.family, &f.job) {
        (_, Some(job)) => format!("{place} job {job}"),
        (Some(family), None) => format!("{place} image {family}"),
        _ => place,
    }
}

/// The monitor's own codes, as the `&'static str` a finding holds.
fn static_code(code: &str) -> &'static str {
    use crate::monitor::{
        BANNED, CERT_CHANGED, RELAY_REFUSED, RELAY_UNREACHABLE, SERVER_ERROR, TOKEN_REJECTED,
        UNREACHABLE,
    };
    [
        UNREACHABLE,
        TOKEN_REJECTED,
        BANNED,
        CERT_CHANGED,
        SERVER_ERROR,
        RELAY_UNREACHABLE,
        RELAY_REFUSED,
    ]
    .into_iter()
    .find(|c| *c == code)
    .unwrap_or(SERVER_ERROR)
}

fn busy(load: f64, cpus: f64) -> bool {
    cpus > 0.0 && load >= BUSY_MIN_LOAD && load / cpus >= BUSY_RATIO
}

fn remember<'a>(kept: &'a mut KeptServer, image: &str, now: i64) -> &'a mut Family {
    let family = crate::analysis::family(image).to_string();
    if !kept.families.contains_key(&family) && kept.families.len() >= MAX_FAMILIES {
        let oldest = kept
            .families
            .iter()
            .min_by_key(|(_, f)| f.last_seen)
            .map(|(k, _)| k.clone());
        if let Some(k) = oldest {
            kept.families.remove(&k);
        }
    }
    let f = kept.families.entry(family).or_insert_with(|| Family {
        first_seen: now,
        ..Family::default()
    });
    f.last_seen = now;
    f.image = Some(image.to_string());
    f
}

/// One family on servers with different images of it (0.3.0): said on the
/// servers whose image fewer of them run (on all of them in a tie), with
/// the images on the page only. A family seen on one server says nothing.
fn versions_differ(kept: &BTreeMap<String, KeptServer>, now: i64, out: &mut Vec<Candidate>) {
    let mut by_family: BTreeMap<&str, BTreeMap<&str, &str>> = BTreeMap::new();
    for (server, k) in kept {
        for (family, f) in &k.families {
            if let Some(image) = f
                .image
                .as_deref()
                .filter(|_| now - f.last_seen < IMAGE_SEEN_SECS)
            {
                by_family.entry(family).or_default().insert(server, image);
            }
        }
    }
    for (family, on) in by_family {
        let mut count: BTreeMap<&str, usize> = BTreeMap::new();
        for image in on.values() {
            *count.entry(image).or_default() += 1;
        }
        if count.len() < 2 {
            continue;
        }
        let most = count.values().copied().max().unwrap_or(0);
        let tie = count.values().filter(|n| **n == most).count() == count.len();
        for (server, image) in &on {
            if count[image] == most && !tie {
                continue;
            }
            let others: Vec<&str> = count.keys().copied().filter(|i| i != image).collect();
            out.push(
                candidate(
                    IMAGE_VERSIONS_DIFFER,
                    NOTICE,
                    json!({"versions": count.len(), "servers": on.len(), "servers_on_this": count[image]}),
                )
                .on_server(server, family)
                .family(family)
                .detail(json!({"image": image, "others": others}))
                .after(VERSIONS_DIFFER_SECS),
            );
        }
    }
}

fn hour_row(h: &Hour) -> Value {
    let avg = |sum: f64, n: u32| (n > 0).then(|| round(sum / f64::from(n), 2));
    json!([
        h.at,
        h.n,
        avg(h.load_sum, h.load_n),
        (h.load_n > 0).then_some(round(h.load_max, 2)),
        avg(h.cores_sum, h.cores_n),
        (h.n > 0).then(|| round(h.slots_used_sum as f64 / f64::from(h.n), 2)),
        h.slots_total,
        h.memory_available_min,
        h.memory_total,
        h.disk_free_min,
        h.busy_idle,
    ])
}

/// Load that the jobs' CPU does not explain, for `SUSTAINED_SECS`: the
/// lowest load of the window against the CPU the jobs used in it.
fn cpu_not_ours(name: &str, samples: &VecDeque<Sample>, now: i64) -> Option<Candidate> {
    let window: Vec<&Sample> = samples
        .iter()
        .filter(|p| p.at >= now - SUSTAINED_SECS)
        .collect();
    let earliest = samples.front()?.at;
    if earliest > now - SUSTAINED_SECS || window.len() < 3 {
        return None;
    }
    let cpus = window.last()?.cpus;
    let lowest = window
        .iter()
        .map(|p| p.load)
        .collect::<Option<Vec<f64>>>()?
        .into_iter()
        .fold(f64::INFINITY, f64::min);
    let any_jobs = window.iter().any(|p| p.jobs > 0);
    // The jobs' CPU over the window: every reading after its first.
    let span = (window.last()?.at - window.first()?.at) as f64;
    let cores = if any_jobs {
        let ms = window[1..]
            .iter()
            .map(|p| p.jobs_cpu_ms)
            .collect::<Option<Vec<f64>>>()?;
        if span <= 0.0 {
            return None;
        }
        ms.iter().sum::<f64>() / 1000.0 / span
    } else {
        0.0
    };
    let unexplained = lowest - cores;
    if !busy(unexplained, cpus) {
        return None;
    }
    let code = if any_jobs {
        HOST_LOAD_ABOVE_JOBS
    } else {
        HOST_BUSY_WITHOUT_JOBS
    };
    Some(
        candidate(
            code,
            WARNING,
            json!({
                "cpus": cpus,
                "load_lowest": round(lowest, 2),
                "jobs_cores": round(cores, 2),
                "unexplained_cores": round(unexplained, 2),
                "minutes": SUSTAINED_SECS / 60,
            }),
        )
        .on_server(name, ""),
    )
}

/// The disk's fall over the last hours, and when it reaches the minimum.
fn disk(name: &str, hours: &[Hour], machine: &Value, now: i64) -> Option<Candidate> {
    let free = machine["disk_free_bytes"].as_f64()?;
    let min = machine["min_free_disk_bytes"].as_f64().unwrap_or(0.0);
    let from = now - DISK_LOOKBACK_HOURS * 3600;
    let old = hours
        .iter()
        .find(|h| h.at >= from && h.disk_free_min.is_some())?;
    let elapsed = (now - old.at) as f64 / 3600.0;
    if elapsed < DISK_MIN_HOURS {
        return None;
    }
    let fall = old.disk_free_min? as f64 - free;
    if fall < DISK_MIN_FALL {
        return None;
    }
    let per_hour = fall / elapsed;
    let left = ((free - min).max(0.0)) / per_hour;
    (left < DISK_ETA_HOURS).then(|| {
        candidate(
            DISK_RUNNING_OUT,
            if left < 6.0 { WARNING } else { NOTICE },
            json!({
                "free_bytes": free as u64,
                "min_free_bytes": min as u64,
                "falling_bytes_per_hour": per_hour as u64,
                "hours_left": round(left, 1),
            }),
        )
        .on_server(name, "")
    })
}

/// One running job against what its family's ended jobs took.
fn job_rules(
    name: &str,
    job: &Value,
    kept: &KeptServer,
    live: &Live,
    now: i64,
    out: &mut Vec<Candidate>,
) {
    let (Some(id), Some(image)) = (job["id"].as_str(), job["image"].as_str()) else {
        return;
    };
    let family = crate::analysis::family(image);
    let started = job["started_at"].as_i64();
    let make = |code, severity, evidence: Value| {
        candidate(code, severity, evidence)
            .on_server(name, id)
            .family(family)
            .job(id, started)
    };
    let known = kept.families.get(family);
    // A script that never prints says nothing by its silence, nor does one
    // still within the time it usually takes.
    if let Some(at) = job["last_output_at"].as_i64() {
        let usual = known.and_then(|f| p90(&f.duration_secs)).unwrap_or(0.0);
        let ran = started.map_or(0, |started| now - started) as f64;
        if now - at >= SILENT_SECS && ran > usual {
            out.push(make(JOB_SILENT, WARNING, json!({"silent_secs": now - at})).since(at));
        }
    }
    let Some(f) = known else {
        return;
    };
    if let (Some(usual), Some(history)) = (p90(&f.cpu_cores), live.jobs_cpu.get(id)) {
        let first = history.iter().find(|(at, _)| *at >= now - SUSTAINED_SECS);
        if let (Some(&(at0, cpu0)), Some(&(at1, cpu1))) = (first, history.back()) {
            let oldest = history.front().map_or(now, |(at, _)| *at);
            if oldest <= now - SUSTAINED_SECS && at1 > at0 {
                let cores = (cpu1 - cpu0) / 1000.0 / (at1 - at0) as f64;
                if cores >= CPU_MIN_CORES && cores >= usual * CPU_TIMES {
                    out.push(make(
                        JOB_CPU_SUSTAINED,
                        WARNING,
                        json!({"cores": round(cores, 2), "family_cores_p90": round(usual, 3), "minutes": SUSTAINED_SECS / 60}),
                    ));
                }
            }
        }
    }
    if let (Some(usual), Some(at)) = (p90(&f.duration_secs), started) {
        let ran = (now - at) as f64;
        if ran > usual * DURATION_TIMES && ran > usual + DURATION_MIN_EXTRA {
            out.push(make(
                JOB_OVERRUNNING,
                NOTICE,
                json!({"running_secs": ran as i64, "family_duration_secs_p90": usual}),
            ));
        }
    }
    if let (Some(usual), Some(bytes)) = (p90(&f.network_bytes), job["network_bytes"].as_f64()) {
        if bytes > usual * NETWORK_TIMES && bytes > NETWORK_MIN_BYTES {
            out.push(make(
                JOB_NETWORK_UNUSUAL,
                WARNING,
                json!({"network_bytes": bytes as u64, "family_network_bytes_p90": usual}),
            ));
        }
    }
}

/// A relay's flags and its PCs from the public invitation not approved yet.
fn relay(r: &Value, out: &mut Vec<Candidate>) {
    let Some(name) = r["name"].as_str() else {
        return;
    };
    if let Some(code) = r["code"].as_str() {
        let c = candidate(static_code(code), WARNING, json!({}))
            .on_relay(name)
            .after(FAILING_SECS);
        out.push(c);
        return;
    }
    let pcs: Vec<&Value> = r["pcs"].as_array().into_iter().flatten().collect();
    let mut flags = BTreeMap::<&str, u64>::new();
    let mut flagged = 0;
    for pc in &pcs {
        let mine: Vec<&str> = pc["flags"]
            .as_array()
            .into_iter()
            .flatten()
            .filter_map(Value::as_str)
            .filter_map(|f| RELAY_FLAG_NAMES.iter().find(|n| **n == f).copied())
            .collect();
        flagged += usize::from(!mine.is_empty());
        for f in mine {
            *flags.entry(f).or_default() += 1;
        }
    }
    let wrong = r["suspects"].as_array().map_or(0, Vec::len);
    if flagged > 0 || wrong > 0 {
        out.push(
            candidate(
                RELAY_FLAGS,
                WARNING,
                json!({"pcs_flagged": flagged, "flags": flags, "wrong_login_addresses": wrong}),
            )
            .on_relay(name),
        );
    }
    let pending = pcs
        .iter()
        .filter(|pc| pc["public"] == true && pc["connected"] == true)
        .filter(|pc| {
            pc["id"]
                .as_str()
                .is_some_and(|id| r["invited"].get(id).is_none())
        })
        .count();
    if pending > 0 {
        out.push(candidate(PC_PUBLIC_JOINED, NOTICE, json!({"pcs": pending})).on_relay(name));
    }
}

/// What the web panel's access log says of the last 24 hours, oldest
/// first: wrong credentials, links or tickets, and sign-ins from an address
/// not seen before. Not acknowledged: they end with their day.
pub fn panel(entries: &[Value], now: i64) -> Vec<Finding> {
    let since = now - 86_400;
    let month = now - 30 * 86_400;
    let what = |e: &Value| {
        e["what"]
            .as_str()
            .unwrap_or("")
            .split(' ')
            .next()
            .unwrap_or("")
            .to_string()
    };
    let recent: Vec<&Value> = entries
        .iter()
        .filter(|e| e["at"].as_i64() >= Some(since))
        .collect();
    let refused = recent
        .iter()
        .filter(|e| what(e).ends_with("_refused"))
        .count();
    let blocked = recent
        .iter()
        .filter(|e| what(e).ends_with("_blocked"))
        .count();
    let addresses: BTreeSet<&str> = recent
        .iter()
        .filter(|e| {
            let w = what(e);
            w.ends_with("_refused") || w.ends_with("_blocked")
        })
        .filter_map(|e| e["ip"].as_str())
        .collect();
    let first = |f: &dyn Fn(&Value) -> bool| {
        recent
            .iter()
            .filter(|e| f(e))
            .filter_map(|e| e["at"].as_i64())
            .min()
            .unwrap_or(now)
    };
    let mut out = Vec::new();
    let finding = |code, severity, since, evidence| Finding {
        key: format!("panel|{code}|"),
        code,
        severity,
        server: None,
        relay: None,
        family: None,
        job: None,
        started_at: None,
        since,
        evidence,
        detail: Value::Null,
        acknowledged: false,
        windows: false,
    };
    if refused + blocked >= PANEL_WRONG_MIN {
        out.push(finding(
            PANEL_WRONG_TRIES,
            WARNING,
            first(&|e: &Value| {
                let w = what(e);
                w.ends_with("_refused") || w.ends_with("_blocked")
            }),
            json!({"refused": refused, "blocked": blocked, "addresses": addresses.len()}),
        ));
    }
    let logins = |e: &&Value| what(e) == "login";
    let known: BTreeSet<&str> = entries
        .iter()
        .filter(logins)
        .filter(|e| e["at"].as_i64().is_some_and(|at| at >= month && at < since))
        .filter_map(|e| e["ip"].as_str())
        .collect();
    if !known.is_empty() {
        let new: BTreeSet<&str> = recent
            .iter()
            .filter(|e| logins(e))
            .filter_map(|e| e["ip"].as_str())
            .filter(|ip| !known.contains(ip))
            .collect();
        if !new.is_empty() {
            out.push(finding(
                PANEL_NEW_ADDRESS,
                NOTICE,
                first(&|e: &Value| {
                    what(e) == "login" && e["ip"].as_str().is_some_and(|ip| new.contains(ip))
                }),
                json!({"addresses": new.len()}),
            ));
        }
    }
    out
}

#[cfg(test)]
mod tests;
