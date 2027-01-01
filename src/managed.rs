//! Managed containers: definitions kept on this machine that the worker
//! starts by itself, with no poll URL and no push. `once` runs when a person
//! asks, `interval` runs again every so often and never twice at a time, and
//! `always` is started again whenever it ends, with a wait that grows.
//!
//! A run is an ordinary job. It goes through `Launcher::launch_managed`, so
//! the allowlist, the slots, a pause, the machine's limits, the safety of the
//! computer's owner and the certificate passthrough apply to it exactly as
//! to a pushed job, and it has a row in the history, a time limit and the
//! reaper. This module adds only what to start and when.
//!
//! The machine works one way at a time: in managed mode it takes no job from
//! outside, and outside it no managed container starts. The mode changes only
//! while nothing runs.
//!
//! What a person wants (enabled, start, stop, the mode) is written to the
//! history file by the page or the CLI. The pass below reads it and acts, so
//! the CLI needs no connection to the service, and a restart loses nothing.

use crate::cli::{emit, Out, EXIT_FAILED, EXIT_INVALID, EXIT_USAGE};
use crate::config::Settings;
use crate::launcher::{check_request, JobSource, LaunchError, LaunchRequest, Launcher};
use crate::store::{JobRecord, ManagedRow, Store};
use crate::{REASON_LAUNCHER, REASON_START_FAILED};
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::BTreeMap;
use std::io::Read as _;
use std::process::ExitCode;
use std::sync::Arc;

pub const MAX_DEFINITIONS: usize = 32;
/// The shortest interval of an `interval` container.
pub const MIN_INTERVAL_SECS: u64 = 60;
pub const MAX_INTERVAL_SECS: u64 = 30 * 24 * 3600;
/// How often the definitions are looked at when nothing woke the pass.
pub const PASS_SECS: u64 = 10;
/// A start the machine refused for now (no slot, a pause, low memory, the
/// owner's safety, Docker down) is tried again this much later.
pub const DEFER_SECS: i64 = 30;
/// The least wait before an `always` container is started again, and the
/// first step of its backoff. It doubles with every run that did not last.
pub const BACKOFF_BASE_SECS: i64 = 30;
pub const BACKOFF_CAP_SECS: i64 = 900;
/// A run of an `always` container that lasted this long was not a crash
/// at start: the count of failures in a row goes back to zero.
pub const STABLE_SECS: i64 = 60;

#[derive(Debug, Clone, Copy, PartialEq, Eq, Serialize, Deserialize)]
#[serde(rename_all = "lowercase")]
pub enum Policy {
    Once,
    Interval,
    Always,
}

impl Policy {
    pub fn name(self) -> &'static str {
        match self {
            Policy::Once => "once",
            Policy::Interval => "interval",
            Policy::Always => "always",
        }
    }
}

/// A definition as a person writes it: the page's form, or a JSON file for
/// `managed apply`. A secret is `"NAME": "value"`, or `"NAME": null` for
/// "the value this machine already has", so a file can be kept anywhere.
#[derive(Debug, Clone, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Input {
    pub name: String,
    pub image: String,
    #[serde(default)]
    pub command: Option<Vec<String>>,
    #[serde(default)]
    pub env: BTreeMap<String, String>,
    #[serde(default)]
    pub secret_env: BTreeMap<String, Option<String>>,
    #[serde(default)]
    pub cpu: Option<f64>,
    #[serde(default, deserialize_with = "size")]
    pub memory: Option<String>,
    #[serde(default, deserialize_with = "size")]
    pub shm: Option<String>,
    #[serde(default)]
    pub timeout_secs: Option<u64>,
    pub policy: Policy,
    #[serde(default)]
    pub interval_secs: Option<u64>,
    #[serde(default)]
    pub enabled: bool,
}

/// `"2g"` or a number of bytes.
fn size<'de, D: serde::Deserializer<'de>>(deserializer: D) -> Result<Option<String>, D::Error> {
    match Option::<Value>::deserialize(deserializer)? {
        None | Some(Value::Null) => Ok(None),
        Some(Value::String(text)) => Ok(Some(text)),
        Some(Value::Number(n)) => Ok(Some(n.to_string())),
        Some(_) => Err(serde::de::Error::custom(
            "a size is a string like \"2g\" or a number of bytes",
        )),
    }
}

/// A definition as it is stored: checked, and with the names of its secrets
/// but none of their values.
#[derive(Debug, Clone, PartialEq, Serialize, Deserialize)]
pub struct Definition {
    pub name: String,
    pub image: String,
    pub command: Option<Vec<String>>,
    pub env: BTreeMap<String, String>,
    pub secret_env: Vec<String>,
    pub cpu: Option<f64>,
    pub memory: Option<String>,
    pub shm: Option<String>,
    pub timeout_secs: Option<u64>,
    pub policy: Policy,
    pub interval_secs: Option<u64>,
}

type Secrets = BTreeMap<String, String>;

/// A refusal with a stable code (`src/hints.rs`) and what was wrong.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Failure {
    pub code: &'static str,
    pub message: String,
}

impl Failure {
    fn new(code: &'static str, message: impl Into<String>) -> Self {
        Failure {
            code,
            message: message.into(),
        }
    }
}

impl From<crate::store::StoreError> for Failure {
    fn from(err: crate::store::StoreError) -> Self {
        Failure::new("MANAGED_FAILED", format!("job history: {err}"))
    }
}

fn invalid(message: impl Into<String>) -> Failure {
    Failure::new("MANAGED_INVALID", message)
}

fn valid_name(name: &str) -> bool {
    (1..=40).contains(&name.len())
        && name.starts_with(|c: char| c.is_ascii_lowercase() || c.is_ascii_digit())
        && name
            .chars()
            .all(|c| c.is_ascii_lowercase() || c.is_ascii_digit() || c == '-' || c == '_')
}

/// Checks a definition against this machine and splits it into what is
/// stored in the open and the secret values. `stored` is what the machine
/// already holds for this name. The image, env, command, timeout, cpu and
/// memory go through `check_request`, the same code that admits a job.
pub fn check(
    input: Input,
    settings: &Settings,
    stored: &Secrets,
) -> Result<(Definition, Secrets), Failure> {
    if !valid_name(&input.name) {
        return Err(invalid(
            "name must be 1-40 characters of lowercase letters, digits, '-' or '_', and start with a letter or digit",
        ));
    }
    match (input.policy, input.interval_secs) {
        (Policy::Interval, None) => {
            return Err(invalid("policy interval needs interval_secs"));
        }
        (Policy::Interval, Some(secs))
            if !(MIN_INTERVAL_SECS..=MAX_INTERVAL_SECS).contains(&secs) =>
        {
            return Err(invalid(format!(
                "interval_secs must be between {MIN_INTERVAL_SECS} and {MAX_INTERVAL_SECS}"
            )));
        }
        (Policy::Once | Policy::Always, Some(_)) => {
            return Err(invalid("interval_secs is only for policy interval"));
        }
        _ => {}
    }
    for (label, value) in [("memory", &input.memory), ("shm", &input.shm)] {
        if let Some(text) = value {
            crate::bytesize::parse_qty(text).map_err(|err| invalid(format!("{label}: {err}")))?;
        }
    }
    let mut secrets = Secrets::new();
    for (key, value) in &input.secret_env {
        if input.env.contains_key(key) {
            return Err(invalid(format!("{key} is in both env and secret_env")));
        }
        match value.as_ref().or_else(|| stored.get(key)) {
            Some(value) if !value.is_empty() => {
                secrets.insert(key.clone(), value.clone());
            }
            Some(_) => return Err(invalid(format!("the secret {key} is empty"))),
            // Named and not given yet: saved, and it does not start until
            // the value is here.
            None => {}
        }
    }
    let definition = Definition {
        name: input.name,
        image: input.image.trim().to_string(),
        command: input.command.filter(|c| !c.is_empty()),
        env: input.env,
        secret_env: input.secret_env.into_keys().collect(),
        cpu: input.cpu,
        memory: input.memory,
        shm: input.shm,
        timeout_secs: input.timeout_secs,
        policy: input.policy,
        interval_secs: input.interval_secs,
    };
    // A value still to come is checked as a name only.
    let mut all = secrets.clone();
    for key in &definition.secret_env {
        all.entry(key.clone()).or_insert_with(|| "x".to_string());
    }
    match check_request(
        request_with(&definition, all, settings),
        settings,
        JobSource::Managed,
    ) {
        Ok(_) => Ok((definition, secrets)),
        Err(LaunchError::Forbidden) => Err(invalid(format!(
            "image {} is not in this machine's allowlist [{}]",
            definition.image,
            settings.allowlist.join(", ")
        ))),
        Err(err) => Err(invalid(err.to_string())),
    }
}

fn request_with(definition: &Definition, secrets: Secrets, settings: &Settings) -> LaunchRequest {
    let bytes = |text: &Option<String>| {
        text.as_deref()
            .and_then(|t| crate::bytesize::parse_qty(t).ok())
    };
    LaunchRequest {
        image: definition.image.clone(),
        env: definition.env.clone().into_iter().chain(secrets).collect(),
        // An `always` container is meant to stay: with no time limit named
        // it gets the longest this machine allows, and is started again
        // when that ends.
        timeout_secs: definition.timeout_secs.or(match definition.policy {
            Policy::Always => Some(settings.max_timeout_secs),
            _ => None,
        }),
        cpu: definition.cpu,
        memory_bytes: bytes(&definition.memory),
        shm_bytes: bytes(&definition.shm),
        command: definition.command.clone(),
        job_key: None,
        callback_url: None,
        concurrency_key: None,
        files: false,
    }
}

fn parse_row(row: &ManagedRow) -> Option<(Definition, Secrets)> {
    Some((
        serde_json::from_str(&row.spec).ok()?,
        serde_json::from_str(&row.secrets).unwrap_or_default(),
    ))
}

fn missing_secrets(definition: &Definition, secrets: &Secrets) -> Vec<String> {
    definition
        .secret_env
        .iter()
        .filter(|key| !secrets.contains_key(*key))
        .cloned()
        .collect()
}

// ---------------------------------------------------------------------------
// What a person asks for. Each is one write to the history file; the pass
// acts on it. The page and the CLI both call these.

fn row_of(store: &Store, name: &str) -> Result<ManagedRow, Failure> {
    store.managed_row(name)?.ok_or_else(|| {
        Failure::new(
            "MANAGED_NOT_FOUND",
            format!("there is no managed container named {name}"),
        )
    })
}

/// Creates or replaces a definition. An edit applies to the next run; a
/// run in progress keeps what it was started with.
pub fn save(store: &Store, settings: &Settings, input: Input) -> Result<Definition, Failure> {
    let existing = store.managed_row(&input.name)?;
    if existing.is_none() && store.managed_rows()?.len() >= MAX_DEFINITIONS {
        return Err(Failure::new(
            "MANAGED_INVALID",
            format!("this machine keeps at most {MAX_DEFINITIONS} managed containers"),
        ));
    }
    let stored: Secrets = existing
        .as_ref()
        .and_then(|row| serde_json::from_str(&row.secrets).ok())
        .unwrap_or_default();
    let enabled = input.enabled;
    let (definition, secrets) = check(input, settings, &stored)?;
    store.save_managed(
        &definition.name,
        &serde_json::to_string(&definition).unwrap_or_default(),
        &serde_json::to_string(&secrets).unwrap_or_default(),
        enabled,
    )?;
    Ok(definition)
}

pub fn save_json(store: &Store, settings: &Settings, bytes: &[u8]) -> Result<Definition, Failure> {
    let input: Input = serde_json::from_slice(bytes).map_err(|err| invalid(err.to_string()))?;
    save(store, settings, input)
}

pub fn set_enabled(store: &Store, name: &str, enabled: bool) -> Result<(), Failure> {
    row_of(store, name)?;
    store.set_managed_enabled(name, enabled)?;
    Ok(())
}

/// Asks for a start now. `Ok(false)`: it is already running.
pub fn start(store: &Store, name: &str) -> Result<bool, Failure> {
    let row = row_of(store, name)?;
    if !store.managed_mode()? {
        return Err(Failure::new(
            "MANAGED_MODE_OFF",
            "managed mode is off: this machine takes jobs from outside and starts no managed container",
        ));
    }
    if !row.enabled {
        return Err(Failure::new(
            "MANAGED_DISABLED",
            format!("{name} is disabled, and a disabled container does not start"),
        ));
    }
    if store.managed_running(name)?.is_some() {
        return Ok(false);
    }
    store.request_managed_start(name)?;
    Ok(true)
}

/// Asks for a stop. The container is killed by the service's next pass, and
/// it stays stopped until a person starts it. `Ok(false)`: it was not
/// running, and is now held all the same.
pub fn stop(store: &Store, name: &str) -> Result<bool, Failure> {
    row_of(store, name)?;
    let running = store.managed_running(name)?.is_some();
    store.request_managed_stop(name)?;
    Ok(running)
}

pub fn remove(store: &Store, name: &str) -> Result<(), Failure> {
    row_of(store, name)?;
    if !store.delete_managed(name)? {
        return Err(Failure::new(
            "MANAGED_RUNNING",
            format!("{name} is running: stop it before removing it"),
        ));
    }
    Ok(())
}

/// Sets, or with None removes, the value of one secret.
pub fn set_secret(
    store: &Store,
    name: &str,
    key: &str,
    value: Option<&str>,
) -> Result<(), Failure> {
    let row = row_of(store, name)?;
    let (definition, mut secrets) = parse_row(&row).ok_or_else(|| {
        invalid(format!(
            "the stored definition of {name} is damaged: save it again"
        ))
    })?;
    if !definition.secret_env.iter().any(|k| k == key) {
        return Err(invalid(format!(
            "{name} has no secret named {key}: its secret_env is [{}]",
            definition.secret_env.join(", ")
        )));
    }
    match value {
        Some("") => return Err(invalid(format!("the secret {key} is empty"))),
        Some(value) if value.len() > 16 * 1024 || value.contains('\0') => {
            return Err(invalid(format!("invalid value for {key}")))
        }
        Some(value) => secrets.insert(key.to_string(), value.to_string()),
        None => secrets.remove(key),
    };
    store.set_managed_secrets(name, &serde_json::to_string(&secrets).unwrap_or_default())?;
    Ok(())
}

/// Changes the mode, only while the worker is idle. From the CLI; the page
/// goes through `Launcher::set_managed_mode`, which ends in the same
/// statement.
pub fn set_mode(store: &Store, managed: bool) -> Result<(), Failure> {
    if store.set_managed_mode(managed)? {
        return Ok(());
    }
    Err(busy(store.running_ids().map(|ids| ids.len()).unwrap_or(0)))
}

pub fn busy(running: usize) -> Failure {
    Failure::new(
        "MANAGED_BUSY",
        format!(
            "the worker is busy: {running} container(s) running or starting. The mode changes only while nothing runs, and nothing was changed"
        ),
    )
}

// ---------------------------------------------------------------------------
// What the page and the CLI show. Never an env value, a secret or a log.

#[derive(Debug, Clone, PartialEq)]
pub struct View {
    pub definition: Definition,
    pub enabled: bool,
    /// `running`, `starting`, `scheduled`, `backoff`, `waiting`,
    /// `needs_secret`, `stopped`, `idle`, `disabled`, or `off` while the
    /// machine is not in managed mode.
    pub state: &'static str,
    /// Why it waits, in this program's words.
    pub note: Option<String>,
    pub running_job: Option<String>,
    pub last: Option<JobRecord>,
    pub failures: i64,
    /// When the next automatic start is due, when one is.
    pub next_start_at: Option<i64>,
    pub secrets_missing: Vec<String>,
}

pub fn views(store: &Store, now: i64) -> Result<(bool, Vec<View>), Failure> {
    let mode = store.managed_mode()?;
    let mut out = Vec::new();
    for row in store.managed_rows()? {
        let Some((definition, secrets)) = parse_row(&row) else {
            continue;
        };
        let running_job = store.managed_running(&row.name)?;
        let last = store.managed_last(&row.name)?;
        let secrets_missing = missing_secrets(&definition, &secrets);
        let due = next_due(&row, &definition, last.as_ref());
        let waiting = row.note.is_some() && now < row.next_attempt_at;
        let (state, next_start_at) = if running_job.is_some() {
            ("running", None)
        } else if !row.enabled {
            ("disabled", None)
        } else if !mode {
            ("off", None)
        } else if !secrets_missing.is_empty() {
            ("needs_secret", None)
        } else if waiting {
            ("waiting", Some(row.next_attempt_at))
        } else if row.start_requested {
            ("starting", None)
        } else if row.held {
            ("stopped", None)
        } else {
            match (definition.policy, due) {
                (Policy::Once, _) => ("idle", None),
                (Policy::Always, Some(at)) if row.failures > 0 && now < at => ("backoff", Some(at)),
                (Policy::Interval, Some(at)) if now < at => ("scheduled", Some(at)),
                _ => ("starting", None),
            }
        };
        out.push(View {
            definition,
            enabled: row.enabled,
            state,
            note: row.note.clone().filter(|_| waiting),
            running_job,
            last,
            failures: row.failures,
            next_start_at,
            secrets_missing,
        });
    }
    Ok((mode, out))
}

pub fn view_json(view: &View) -> Value {
    let d = &view.definition;
    json!({
        "name": d.name,
        "image": d.image,
        "policy": d.policy.name(),
        "interval_secs": d.interval_secs,
        "enabled": view.enabled,
        "state": view.state,
        "note": view.note,
        "running_job": view.running_job,
        "failures": view.failures,
        "next_start_at": view.next_start_at.map(crate::status::unix_to_iso),
        "secrets_missing": view.secrets_missing,
        "last": view.last.as_ref().map(crate::jobs::job_json),
    })
}

/// A definition as `managed show` prints it, which `managed apply` takes
/// back unchanged: every secret is `null`, "the value this machine has".
pub fn definition_json(definition: &Definition, enabled: bool) -> Value {
    let secrets: BTreeMap<&str, Value> = definition
        .secret_env
        .iter()
        .map(|key| (key.as_str(), Value::Null))
        .collect();
    json!({
        "name": definition.name,
        "image": definition.image,
        "command": definition.command,
        "env": definition.env,
        "secret_env": secrets,
        "cpu": definition.cpu,
        "memory": definition.memory,
        "shm": definition.shm,
        "timeout_secs": definition.timeout_secs,
        "policy": definition.policy.name(),
        "interval_secs": definition.interval_secs,
        "enabled": enabled,
    })
}

// ---------------------------------------------------------------------------
// The pass: what is wanted against what is there.

pub fn backoff_secs(failures: i64) -> i64 {
    let steps = failures.clamp(1, 16) - 1;
    (BACKOFF_BASE_SECS << steps).min(BACKOFF_CAP_SECS)
}

/// What the end of a run means for the next start: the failures in a row
/// and the earliest automatic start. A stop a person asked for is not a
/// failure and changes neither.
pub fn account(policy: Policy, failures: i64, job: &JobRecord, now: i64) -> (i64, i64) {
    if job.reason.as_deref() == Some(REASON_LAUNCHER) {
        return (failures, 0);
    }
    let ended = job.ended_at.unwrap_or(now);
    let never_started = job.reason.as_deref() == Some(REASON_START_FAILED);
    match policy {
        Policy::Always => {
            // What counts is whether it stayed up, not its exit code: a
            // container that exits 0 at once would loop just the same.
            if !never_started && job.duration_secs().unwrap_or(0) >= STABLE_SECS {
                (0, ended + BACKOFF_BASE_SECS)
            } else {
                let failures = failures + 1;
                (failures, ended + backoff_secs(failures))
            }
        }
        // The interval is the wait. The count is for the person reading.
        Policy::Interval | Policy::Once => {
            if crate::jobs::status_of(job) == "ok" {
                (0, 0)
            } else {
                (failures + 1, 0)
            }
        }
    }
}

/// When the next automatic start is due. None: only a person starts it.
fn next_due(row: &ManagedRow, definition: &Definition, last: Option<&JobRecord>) -> Option<i64> {
    let started = row
        .last_started_at
        .into_iter()
        .chain(last.map(|job| job.started_at))
        .max();
    match definition.policy {
        Policy::Once => None,
        // Start to start. A run that took longer than the interval is
        // followed by the next at once, never joined by it; intervals
        // missed while the service was down are one run, not several.
        Policy::Interval => Some(
            started
                .map(|at| at + definition.interval_secs.unwrap_or(MIN_INTERVAL_SECS) as i64)
                .unwrap_or(0)
                .max(row.next_attempt_at),
        ),
        Policy::Always => Some(
            started
                .map(|at| at + BACKOFF_BASE_SECS)
                .unwrap_or(0)
                .max(row.next_attempt_at),
        ),
    }
}

fn deferral(err: &LaunchError) -> String {
    match err {
        LaunchError::Draining => "the worker is paused".to_string(),
        LaunchError::NoSlots { total, used, .. } => {
            format!("no free slot ({used} of {total} in use)")
        }
        LaunchError::Forbidden => "image is not allowlisted".to_string(),
        other => other.to_string(),
    }
}

/// One look at every definition. It ends the runs a person asked to stop,
/// counts the runs that ended, and starts what is due and may start. It
/// never starts a second run of a definition, and never anything outside
/// managed mode.
pub async fn pass(launcher: &Arc<Launcher>) {
    let _one = launcher.managed_pass.lock().await;
    let store = launcher.store().clone();
    let rows = match store.managed_rows() {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(error = %err, "managed containers");
            return;
        }
    };
    let mode = store.managed_mode().unwrap_or(false);
    for row in rows {
        if let Err(err) = one(launcher, &store, row, mode).await {
            tracing::warn!(error = %err, "managed containers");
        }
    }
}

async fn one(
    launcher: &Arc<Launcher>,
    store: &Store,
    row: ManagedRow,
    mode: bool,
) -> Result<(), crate::store::StoreError> {
    let name = row.name.as_str();
    let Some((definition, secrets)) = parse_row(&row) else {
        return Ok(());
    };
    let mut running = store.managed_running(name)?;
    // Ask Docker about the run: a container that ended with nobody told
    // (Docker restarted, the event was missed) is closed here.
    if let Some(id) = &running {
        match launcher.job(id, false).await {
            Ok(Some(job)) if job.is_finished() => running = None,
            Ok(_) => {}
            // Docker did not answer. Nothing is known, so nothing is done.
            Err(_) => return Ok(()),
        }
    }
    if row.stop_requested {
        if let Some(id) = &running {
            match launcher.stop(id).await {
                Ok(_) => tracing::info!(name, %id, "managed container stopped on request"),
                // Docker did not answer: the request stays for the next pass.
                Err(_) => return Ok(()),
            }
        }
        store.clear_managed_stop(name)?;
        // Counted on the next pass, which the end of the job wakes.
        return Ok(());
    }

    // Count the last run once it has ended.
    let last = store.managed_last(name)?;
    let now = launcher.now();
    let mut next_attempt_at = row.next_attempt_at;
    let mut failures = row.failures;
    match &last {
        Some(job) if job.is_finished() && row.accounted_job.as_deref() != Some(&job.id) => {
            (failures, next_attempt_at) = account(definition.policy, row.failures, job, now);
            store.note_managed_ended(name, &job.id, failures, next_attempt_at)?;
            if failures > 0 && definition.policy == Policy::Always {
                tracing::warn!(
                    name,
                    failures,
                    wait_secs = (next_attempt_at - now).max(0),
                    "managed container ended early; waiting before the next start"
                );
            }
        }
        // The history no longer has the run that was started (it was purged
        // before it was counted). Nothing says it went well.
        None if row.last_job.is_some() && row.accounted_job != row.last_job => {
            failures += 1;
            next_attempt_at = now + backoff_secs(failures);
            store.note_managed_ended(
                name,
                row.last_job.as_deref().unwrap_or_default(),
                failures,
                next_attempt_at,
            )?;
        }
        _ => {}
    }
    if running.is_some() {
        return Ok(());
    }
    if !mode || !row.enabled {
        if row.start_requested {
            store.clear_managed_start(name)?;
        }
        return Ok(());
    }

    let counted = ManagedRow {
        next_attempt_at,
        failures,
        ..row.clone()
    };
    let due = if row.start_requested {
        // Asked by a person: now, unless the machine has just refused it.
        now >= next_attempt_at || row.note.is_none()
    } else {
        !row.held && next_due(&counted, &definition, last.as_ref()).is_some_and(|at| now >= at)
    };
    if !due {
        return Ok(());
    }
    let missing = missing_secrets(&definition, &secrets);
    let refused = if missing.is_empty() {
        let request = request_with(&definition, secrets, launcher.settings());
        match launcher.launch_managed(name, request).await {
            Ok(job) => {
                store.note_managed_started(name, &job.id, job.started_at)?;
                tracing::info!(name, id = %job.id, policy = definition.policy.name(), "managed container started");
                return Ok(());
            }
            Err(LaunchError::AlreadyRunning | LaunchError::JobsMode) => return Ok(()),
            Err(err) => deferral(&err),
        }
    } else {
        format!(
            "the secret {} has no value on this machine",
            missing.join(", ")
        )
    };
    // Not a failure of the container: it did not run. Try again later, and
    // say why once.
    if row.note.as_deref() != Some(refused.as_str()) {
        tracing::warn!(name, why = %refused, "managed container not started; trying again later");
    }
    store.note_managed_deferred(name, &refused, now + DEFER_SECS)?;
    Ok(())
}

pub fn spawn(launcher: Arc<Launcher>) {
    crate::alive::keep("managed and repeats", move || turn(launcher.clone()));
}

async fn turn(launcher: Arc<Launcher>) {
    loop {
        pass(&launcher).await;
        crate::repeat::pass(&launcher).await;
        tokio::select! {
            _ = tokio::time::sleep(std::time::Duration::from_secs(PASS_SECS)) => {}
            _ = launcher.managed_changed.notified() => {
                // Never a spin, whatever keeps waking it.
                tokio::time::sleep(std::time::Duration::from_secs(1)).await;
            }
        }
    }
}

// ---------------------------------------------------------------------------
// shutup-and-run managed

pub fn usage() -> &'static str {
    "\
shutup-and-run managed [list] [--json]
    the managed containers of this machine: policy, state, the last run.
shutup-and-run managed mode [on|off]
    managed mode. On: the worker starts its own managed containers and takes
    no job from the poll URL or from POST /v1/jobs. Off (the default): the
    opposite. It changes only while no container runs or is starting.
shutup-and-run managed apply FILE|-
    create or replace one definition from a JSON file (examples/managed/).
    Checked like a job before anything is written.
shutup-and-run managed show NAME
    the definition, as `apply` takes it. Secret values are never printed.
shutup-and-run managed secret NAME KEY [--unset]
    set the value of a secret, read from stdin; it goes nowhere else.
shutup-and-run managed enable|disable NAME
    a disabled container is never started. One that is running when it is
    disabled finishes its run; `stop` ends it now.
shutup-and-run managed start|stop NAME
    start now, or kill the running container. A stopped container stays
    stopped until `start`. The running service acts within 10 seconds.
shutup-and-run managed remove NAME

Policies: once (runs only on `start`), interval (again every interval_secs,
never two at a time), always (started again whenever it ends, after a wait
that doubles from 30 s to 15 min while its runs last under a minute).
No questions, --json, exit codes 0 ok, 1 failed, 2 usage, 3 invalid."
}

fn failed(failure: Failure) -> Out {
    let code = match failure.code {
        "MANAGED_INVALID" => EXIT_INVALID,
        _ => EXIT_FAILED,
    };
    let mut out = Out::fail(code, failure.message);
    out.json["code"] = json!(failure.code);
    out
}

fn list_text(mode: bool, views: &[View], now: i64) -> String {
    let mut text = format!(
        "managed mode: {}\n",
        if mode {
            "on (no job is taken from outside)"
        } else {
            "off (jobs are taken from outside; no managed container starts)"
        }
    );
    for view in views {
        let d = &view.definition;
        let policy = match d.interval_secs {
            Some(secs) => format!("interval {secs}s"),
            None => d.policy.name().to_string(),
        };
        let last = match &view.last {
            Some(job) => format!(
                "last {} {}",
                crate::jobs::status_of(job),
                crate::status::unix_to_iso(job.ended_at.unwrap_or(job.started_at))
            ),
            None => "never ran".to_string(),
        };
        let next = match view.next_start_at {
            Some(at) => format!(", next in {}s", (at - now).max(0)),
            None => String::new(),
        };
        text.push_str(&format!(
            "{:<24} {:<14} {:<12} {last}{next}  {}\n",
            d.name, policy, view.state, d.image
        ));
        if let Some(note) = &view.note {
            text.push_str(&format!("    waiting: {note}\n"));
        }
        if view.failures > 0 {
            text.push_str(&format!("    failures in a row: {}\n", view.failures));
        }
        if !view.secrets_missing.is_empty() {
            text.push_str(&format!(
                "    secrets without a value: {}\n",
                view.secrets_missing.join(", ")
            ));
        }
    }
    if views.is_empty() {
        text.push_str("no managed containers");
    }
    text.trim_end().to_string()
}

/// Every subcommand against a history file. `stdin` is what `apply -` and
/// `secret` read.
pub fn run(
    store: &Store,
    settings: &Settings,
    words: &[&str],
    stdin: &mut dyn std::io::Read,
    now: i64,
) -> Out {
    let read = |file: &str, stdin: &mut dyn std::io::Read| -> Result<Vec<u8>, Out> {
        let mut bytes = Vec::new();
        if file == "-" {
            std::io::Read::take(stdin, 1024 * 1024)
                .read_to_end(&mut bytes)
                .map_err(|err| Out::fail(EXIT_FAILED, format!("stdin: {err}")))?;
            Ok(bytes)
        } else {
            std::fs::read(file).map_err(|err| Out::fail(EXIT_FAILED, format!("{file}: {err}")))
        }
    };
    let done = |result: Result<(), Failure>, json: Value, text: String| match result {
        Ok(()) => Out::ok(json, text),
        Err(failure) => failed(failure),
    };
    match *words {
        [] | ["list"] => match views(store, now) {
            Ok((mode, views)) => Out::ok(
                json!({
                    "mode": if mode { "managed" } else { "jobs" },
                    "containers": views.iter().map(view_json).collect::<Vec<_>>(),
                }),
                list_text(mode, &views, now),
            ),
            Err(failure) => failed(failure),
        },
        ["mode"] => match store.managed_mode() {
            Ok(mode) => Out::ok(
                json!({"mode": if mode { "managed" } else { "jobs" }}),
                format!("managed mode: {}", if mode { "on" } else { "off" }),
            ),
            Err(err) => failed(err.into()),
        },
        ["mode", to @ ("on" | "off")] => done(
            set_mode(store, to == "on"),
            json!({"mode": if to == "on" { "managed" } else { "jobs" }}),
            if to == "on" {
                "managed mode is on: enabled managed containers start, and no job is taken from outside".to_string()
            } else {
                "managed mode is off: the worker takes jobs from outside again".to_string()
            },
        ),
        ["apply", file] => {
            let bytes = match read(file, stdin) {
                Ok(bytes) => bytes,
                Err(out) => return out,
            };
            match save_json(store, settings, &bytes) {
                Ok(definition) => {
                    let missing = store
                        .managed_row(&definition.name)
                        .ok()
                        .flatten()
                        .and_then(|row| parse_row(&row))
                        .map(|(d, s)| missing_secrets(&d, &s))
                        .unwrap_or_default();
                    let mut text = format!("saved {}", definition.name);
                    if !missing.is_empty() {
                        text.push_str(&format!(
                            "\nit will not start until these secrets have a value: {}\n\
                             set each with: shutup-and-run managed secret {} KEY   (value on stdin)",
                            missing.join(", "),
                            definition.name
                        ));
                    }
                    Out::ok(
                        json!({"name": definition.name, "secrets_missing": missing}),
                        text,
                    )
                }
                Err(failure) => failed(failure),
            }
        }
        ["show", name] => match row_of(store, name) {
            Ok(row) => match parse_row(&row) {
                Some((definition, _)) => {
                    let json = definition_json(&definition, row.enabled);
                    let text = serde_json::to_string_pretty(&json).unwrap_or_default();
                    Out::ok(json!({"definition": json}), text)
                }
                None => failed(invalid(format!(
                    "the stored definition of {name} is damaged: save it again"
                ))),
            },
            Err(failure) => failed(failure),
        },
        ["secret", name, key, "--unset"] => done(
            set_secret(store, name, key, None),
            json!({"name": name, "secret": key, "set": false}),
            format!("{key} of {name} has no value now"),
        ),
        ["secret", name, key] => {
            let mut value = String::new();
            if let Err(err) = std::io::Read::take(&mut *stdin, 64 * 1024).read_to_string(&mut value)
            {
                return Out::fail(EXIT_FAILED, format!("stdin: {err}"));
            }
            done(
                set_secret(store, name, key, Some(value.trim_end_matches(['\n', '\r']))),
                json!({"name": name, "secret": key, "set": true}),
                format!("{key} of {name} is set"),
            )
        }
        [verb @ ("enable" | "disable"), name] => done(
            set_enabled(store, name, verb == "enable"),
            json!({"name": name, "enabled": verb == "enable"}),
            if verb == "enable" {
                format!("{name} is enabled")
            } else {
                format!("{name} is disabled: nothing starts it. A run in progress finishes; `shutup-and-run managed stop {name}` ends it now")
            },
        ),
        ["start", name] => match start(store, name) {
            Ok(asked) => Out::ok(
                json!({"name": name, "requested": asked, "already_running": !asked}),
                if asked {
                    format!("start of {name} requested: the running service acts within {PASS_SECS} seconds")
                } else {
                    format!("{name} is already running")
                },
            ),
            Err(failure) => failed(failure),
        },
        ["stop", name] => match stop(store, name) {
            Ok(running) => Out::ok(
                json!({"name": name, "requested": running, "held": true}),
                if running {
                    format!("stop of {name} requested: the running service acts within {PASS_SECS} seconds. It stays stopped until `start`")
                } else {
                    format!("{name} was not running. It stays stopped until `start`")
                },
            ),
            Err(failure) => failed(failure),
        },
        ["remove", name] => done(
            remove(store, name),
            json!({"name": name, "removed": true}),
            format!("removed {name}"),
        ),
        _ => Out::fail(EXIT_USAGE, format!("unknown command. {}", usage())),
    }
}

pub fn managed_cli(args: &[String]) -> ExitCode {
    let as_json = args.iter().any(|a| a == "--json");
    if args
        .iter()
        .any(|a| matches!(a.as_str(), "-h" | "--help" | "help"))
    {
        println!("{}", usage());
        return ExitCode::SUCCESS;
    }
    let words: Vec<&str> = args
        .iter()
        .map(String::as_str)
        .filter(|a| *a != "--json")
        .collect();
    let settings = match Settings::load() {
        // What the panel set of a server counts too.
        Ok(settings) => crate::capacity::in_force(&settings),
        Err(err) => return emit(Out::fail(EXIT_INVALID, err.0), as_json),
    };
    let store = match Store::open(&settings.history_path) {
        Ok(store) => store,
        Err(err) => {
            return emit(
                Out::fail(
                    EXIT_FAILED,
                    format!("{}: {err}", settings.history_path.display()),
                ),
                as_json,
            )
        }
    };
    let out = run(
        &store,
        &settings,
        &words,
        &mut std::io::stdin(),
        crate::status::now_unix(),
    );
    emit(out, as_json)
}

#[cfg(test)]
mod tests;
