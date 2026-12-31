//! A server's capacity: how many jobs at once, what each may use and what the
//! machine keeps, set live from the panel (0.4.9; the slots since 0.3.5); what
//! each task really used, which is what admission keeps for its next run; and
//! the typed operational checks.
use std::sync::Arc;

use axum::body::Bytes;
use axum::extract::{Query, State};
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::json;

use crate::config::Settings;
use crate::launcher::{LaunchError, Launcher};
use crate::store::CapacityState;

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Edit {
    pub max_slots: usize,
    /// Absent: as it is (0.4.9).
    #[serde(default)]
    pub max_job_memory_bytes: Option<u64>,
    #[serde(default)]
    pub min_free_memory_bytes: Option<u64>,
    pub revision: i64,
    pub operation_id: String,
}

/// Why an edit is refused. The code goes out as it is.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Refused {
    Disabled,
    Upgrading,
    Ceiling,
    /// The memory does not fit this machine, or is under the least.
    Memory,
    /// A repeat asks for more than the new limit: it would never start again.
    Repeat,
    /// Its micro apps have those slots, and one stays for the jobs.
    Apps,
    Unavailable,
}

/// The three values in force.
#[derive(Clone, Copy, Debug, PartialEq, Eq)]
pub struct Values {
    pub max_slots: usize,
    pub job_memory: Option<u64>,
    pub free_memory: u64,
}

impl Values {
    pub fn of(settings: &Settings) -> Self {
        Self {
            max_slots: settings.max_slots,
            job_memory: settings.max_job_memory,
            free_memory: settings.min_free_memory,
        }
    }
}

/// What the machine's config says of them, kept beside an edit: a later
/// change there is the last word (`Store::settle_capacity`). None is the
/// profile's own figure, which may follow the machine and is no one's change.
#[derive(Clone, Debug, PartialEq, Eq, Serialize, Deserialize)]
pub struct Base {
    pub max_slots: usize,
    pub job_memory: Option<u64>,
    pub free_memory: Option<u64>,
}

impl Base {
    pub fn of(settings: &Settings) -> Self {
        Self {
            max_slots: settings.max_slots,
            job_memory: settings
                .max_job_memory
                .filter(|_| settings.max_job_memory_default.is_none()),
            free_memory: settings
                .min_free_memory_default
                .is_none()
                .then_some(settings.min_free_memory),
        }
    }
}

/// The config with what the panel set on top.
pub fn overlay(settings: &mut Settings, state: &CapacityState) {
    if let Some(slots) = state.max_slots {
        settings.max_slots = slots;
    }
    if let Some(memory) = state.job_memory {
        settings.max_job_memory = Some(memory);
        settings.max_job_memory_default = None;
    }
    if let Some(memory) = state.free_memory {
        settings.min_free_memory = memory;
        settings.min_free_memory_default = None;
    }
}

/// The settings in force, for a command at the machine: the service keeps
/// what the panel set in its history.
pub fn in_force(config: &Settings) -> Settings {
    let mut settings = config.clone();
    if settings.server && settings.history_path.exists() {
        if let Ok(store) = crate::store::Store::open(&settings.history_path) {
            if let Ok(state) = store.capacity_state() {
                overlay(&mut settings, &state);
            }
            crate::robotfiles::overlay(&mut settings, &store);
            crate::permits::overlay(&mut settings, &store);
        }
    }
    settings
}

const MIB: u64 = 1024 * 1024;
/// The least the panel may set: under these a job, or the machine, cannot
/// live. The config at the machine takes less.
pub const LEAST_JOB: u64 = 128 * MIB;
pub const LEAST_FREE: u64 = 256 * MIB;
/// How far back a task's runs count.
pub const TASK_SECS: i64 = 7 * 86_400;
/// The runs with a reading before what a task used is trusted.
pub const TRUSTED: u64 = crate::jobs::MIN_MEASURED_PER_IMAGE as u64;
/// The most tasks looked at, those with most runs first.
pub const MAX_TASKS: usize = 50;

/// What the runs of one task used.
#[derive(Clone, Copy, Debug, Default, PartialEq, Eq)]
pub struct Use {
    pub measured: u64,
    pub peak: Option<u64>,
    /// Runs the kernel ended for memory.
    pub oom: u64,
}

impl Use {
    /// The memory to keep for its next run: its highest peak and a quarter
    /// more, for what the readings (one every 30 seconds) missed. None, the
    /// whole limit: too few readings, or one ran out of memory.
    pub fn wanted(&self) -> Option<u64> {
        let peak = self
            .peak
            .filter(|_| self.oom == 0 && self.measured >= TRUSTED)?;
        let step = 64 * MIB;
        Some(((peak + peak / 4).div_ceil(step) * step).max(256 * MIB))
    }
}

#[derive(Clone, Debug, PartialEq, Eq)]
pub struct Task {
    pub image: String,
    pub repeat_id: Option<String>,
    pub label: Option<String>,
    pub runs: u64,
    pub used: Use,
    /// The memory its requests named: that is what is kept for it.
    pub named: Option<u64>,
    /// The limit it had when it ran out of memory, when it was the machine's.
    pub oom_limit: Option<u64>,
    /// A script of a Windows server: the whole limit is kept, whatever it used.
    pub whole: bool,
}

impl Task {
    fn wanted(&self) -> Option<u64> {
        self.named
            .or_else(|| self.used.wanted().filter(|_| !self.whole))
    }
    fn reserved(&self, limit: u64) -> u64 {
        self.named
            .unwrap_or_else(|| self.wanted().map_or(limit, |w| w.min(limit)))
    }
}

/// How many jobs the memory takes at once: all of the heaviest task, and all
/// of the lightest.
#[derive(Clone, Copy, Debug, PartialEq, Eq, Serialize)]
pub struct Fit {
    pub min: u64,
    pub max: u64,
}

pub fn fit(quota: u64, limit: u64, tasks: &[Task]) -> Fit {
    let each = tasks.iter().map(|t| t.reserved(limit));
    let most = each.clone().max().unwrap_or(limit).max(1);
    let least = each.min().unwrap_or(limit).max(1);
    Fit {
        min: quota / most,
        max: quota / least,
    }
}

#[derive(Clone, Debug, PartialEq, Serialize)]
pub struct Suggestion {
    pub max_slots: usize,
    pub max_job_memory_bytes: u64,
    pub min_free_memory_bytes: u64,
    pub fit: Fit,
    /// `RAISE_MEMORY_OOM`, `RAISE_MEMORY_PEAK`, `MORE_SLOTS`, `FEWER_SLOTS`;
    /// none: what is in force already fits what was seen.
    pub reasons: Vec<&'static str>,
}

/// What the machine is, beside its three values.
#[derive(Clone, Copy, Debug)]
pub struct Room {
    pub total: u64,
    pub cpus: u64,
    pub job_cpus: Option<f64>,
    pub ceiling: usize,
    /// Work was refused for lack of a slot, or the slots were often full.
    pub demand: bool,
}

/// What would serve the tasks seen better. None without enough readings. It
/// raises the memory of a job, and never lowers it: what a light task does
/// not use is already free for the others.
pub fn suggest(now: Values, room: Room, tasks: &[Task]) -> Option<Suggestion> {
    let limit = now.job_memory?;
    let known = tasks
        .iter()
        .any(|t| t.used.measured >= TRUSTED || t.oom_limit.is_some());
    if !known || room.total == 0 {
        return None;
    }
    let quota = room.total.saturating_sub(now.free_memory);
    let mut reasons = Vec::new();
    let step = 256 * MIB;
    let up = |bytes: u64| bytes.div_ceil(step) * step;
    // Only the tasks that take the machine's limit.
    let own = || tasks.iter().filter(|t| t.named.is_none());
    // A task that ran out at a limit needs more than it: a third more.
    let after_oom = own()
        .filter_map(|t| t.oom_limit)
        .max()
        .map_or(0, |l| up(l + l / 3));
    let by_peak = own()
        .filter(|t| t.used.oom == 0 && t.used.measured >= TRUSTED)
        .filter_map(|t| t.used.peak)
        .filter(|peak| *peak > limit / 10 * 9)
        .max()
        .map_or(0, |p| up(p + p / 4));
    let mut memory = limit;
    for (needed, reason) in [
        (after_oom, "RAISE_MEMORY_OOM"),
        (by_peak, "RAISE_MEMORY_PEAK"),
    ] {
        let needed = needed.min(quota);
        if needed > memory {
            memory = needed;
            reasons.push(reason);
        }
    }
    let fit = fit(quota, memory, tasks);
    let by_cpu = room
        .job_cpus
        .filter(|c| *c > 0.0)
        .map_or(256, |c| (room.cpus as f64 / c).floor() as u64);
    let slots = now.max_slots as u64;
    let more = fit
        .max
        .min(by_cpu)
        .min(room.ceiling as u64)
        .min(slots + (slots / 4).max(1));
    let max_slots = if fit.max < slots {
        reasons.push("FEWER_SLOTS");
        fit.max.max(1)
    } else if room.demand && more > slots {
        reasons.push("MORE_SLOTS");
        more
    } else {
        slots
    };
    if max_slots == slots {
        reasons.retain(|r| *r != "FEWER_SLOTS");
    }
    Some(Suggestion {
        max_slots: max_slots as usize,
        max_job_memory_bytes: memory,
        min_free_memory_bytes: now.free_memory,
        fit,
        reasons,
    })
}

#[derive(Clone, Debug, Serialize)]
pub struct Change {
    pub revision: i64,
    pub operation_id: String,
    pub at: i64,
    pub previous: usize,
    pub max_slots: usize,
    // 0.4.9: absent on a change made before.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_max_job_memory_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub max_job_memory_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub previous_min_free_memory_bytes: Option<u64>,
    #[serde(skip_serializing_if = "Option::is_none")]
    pub min_free_memory_bytes: Option<u64>,
}

pub(crate) fn operation_ok(id: &str) -> bool {
    id.len() == 32 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

fn error(status: StatusCode, code: &str) -> Response {
    (status, Json(json!({"error": code, "code": code}))).into_response()
}

pub(crate) async fn read(State(launcher): State<Arc<Launcher>>) -> Response {
    if let Ok(state) = snapshot(&launcher).await {
        Json(state).into_response()
    } else {
        error(StatusCode::SERVICE_UNAVAILABLE, "SLOT_STATE_UNAVAILABLE")
    }
}

async fn snapshot(launcher: &Launcher) -> Result<serde_json::Value, LaunchError> {
    let config = launcher.settings();
    let settings = launcher.effective();
    let slots = launcher.slots().await.ok();
    let state = launcher
        .store()
        .capacity_state()
        .map_err(|_| LaunchError::Unavailable("slot history unavailable".into()))?;
    let effective = settings.max_slots;
    let slots = slots.filter(|slots| slots.total == effective);
    let total = launcher.machine_memory();
    Ok(json!({
        "configured_max_slots": config.max_slots,
        "effective_max_slots": effective,
        "local_max_slots": config.remote_max_slots,
        "revision": state.revision,
        "used": slots.as_ref().map(|slots| slots.used),
        "free": slots.as_ref().map(|slots| slots.free),
        "repeats_waiting": slots.as_ref().map(|slots| slots.waiting),
        "draining": launcher.draining()?,
        "max_starting": settings.max_starting,
        "max_jobs_per_key": settings.max_jobs_per_key,
        "max_job_memory_bytes": settings.max_job_memory,
        "max_job_cpus": settings.max_job_cpus,
        // 0.4.9: the memory is set here too. What the config says beside what
        // is in force, and the figure the profile gives this machine.
        "configured_max_job_memory_bytes": config.max_job_memory,
        "min_free_memory_bytes": settings.min_free_memory,
        "configured_min_free_memory_bytes": config.min_free_memory,
        "default_min_free_memory_bytes": match config.scripts {
            true => crate::resources::windows_server_min_free_memory(total),
            false => crate::resources::server_min_free_memory(total),
        },
        "memory_total_bytes": total,
        "least_job_memory_bytes": LEAST_JOB,
        "least_free_memory_bytes": LEAST_FREE,
    }))
}

pub(crate) async fn update(State(launcher): State<Arc<Launcher>>, body: Bytes) -> Response {
    let Ok(edit) = serde_json::from_slice::<Edit>(&body) else {
        return error(StatusCode::BAD_REQUEST, "SLOT_EDIT_INVALID");
    };
    if !(1..=256).contains(&edit.max_slots)
        || edit.revision < 0
        || !operation_ok(&edit.operation_id)
    {
        return error(StatusCode::BAD_REQUEST, "SLOT_EDIT_INVALID");
    }
    match launcher.change_capacity(&edit).await {
        Ok(Some(change)) => Json(json!({"change": change})).into_response(),
        Ok(None) => error(StatusCode::CONFLICT, "SLOT_REVISION_CONFLICT"),
        Err(why) => {
            let (status, code) = match why {
                Refused::Upgrading => (StatusCode::CONFLICT, "SLOT_UPGRADE_IN_PROGRESS"),
                Refused::Disabled => (StatusCode::CONFLICT, "SLOT_EDIT_DISABLED"),
                Refused::Ceiling => (StatusCode::BAD_REQUEST, "SLOT_LOCAL_LIMIT"),
                Refused::Memory => (StatusCode::BAD_REQUEST, "CAPACITY_MEMORY_INVALID"),
                Refused::Repeat => (StatusCode::BAD_REQUEST, "CAPACITY_BELOW_REPEAT"),
                Refused::Apps => (StatusCode::BAD_REQUEST, "CAPACITY_BELOW_APPS"),
                Refused::Unavailable => (StatusCode::SERVICE_UNAVAILABLE, "SLOT_STATE_UNAVAILABLE"),
            };
            error(status, code)
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(crate) struct HistoryQuery {
    limit: Option<usize>,
    operation_id: Option<String>,
}

pub(crate) async fn history(
    State(launcher): State<Arc<Launcher>>,
    Query(query): Query<HistoryQuery>,
) -> Response {
    let limit = query.limit.unwrap_or(20);
    if !(1..=100).contains(&limit)
        || query
            .operation_id
            .as_deref()
            .is_some_and(|id| !operation_ok(id))
    {
        return error(StatusCode::BAD_REQUEST, "SLOT_HISTORY_INVALID");
    }
    match launcher
        .store()
        .slot_history(limit, query.operation_id.as_deref())
    {
        Ok(changes) => Json(json!({"changes": changes})).into_response(),
        Err(_) => error(StatusCode::SERVICE_UNAVAILABLE, "SLOT_STATE_UNAVAILABLE"),
    }
}

pub(crate) async fn checks(State(launcher): State<Arc<Launcher>>) -> Response {
    let Ok(capacity) = snapshot(&launcher).await else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "SLOT_STATE_UNAVAILABLE");
    };
    let machine = launcher.machine_health();
    let settings = launcher.effective();
    let Ok(rows) = launcher.store().recent(crate::jobs::DEFAULT_LIMIT) else {
        return error(StatusCode::SERVICE_UNAVAILABLE, "SLOT_STATE_UNAVAILABLE");
    };
    let usage = crate::jobs::summary(&rows);
    let effective = capacity["effective_max_slots"].as_u64().unwrap_or(1);
    let docker_available = capacity["used"].is_number();
    let suggested = match (
        machine["memory_total_bytes"].as_u64(),
        settings.max_job_memory.filter(|limit| *limit > 0),
        usage.memory_peak_max,
    ) {
        (Some(total), Some(per_job), Some(peak))
            if docker_available
                && usage.measured >= crate::jobs::MIN_MEASURED
                && peak <= per_job
                && machine["shortage"].is_null() =>
        {
            let budget = total.saturating_sub(settings.min_free_memory);
            let cpu_limit = match (machine["cpus"].as_u64(), settings.max_job_cpus) {
                (Some(cpus), Some(per_job)) if per_job > 0.0 => {
                    (cpus as f64 / per_job).floor() as u64
                }
                _ => 256,
            };
            let fit = (budget / per_job)
                .min(cpu_limit)
                .min(settings.remote_max_slots.unwrap_or(256) as u64);
            (fit > effective).then_some(fit)
        }
        _ => None,
    };
    let worker = launcher.worker_report(&capacity, &machine);
    let tasks = launcher.tasks_seen(true);
    let count = |key: &str| worker["week"][key].as_u64().unwrap_or(0);
    let total = machine["memory_total_bytes"].as_u64().unwrap_or(0);
    let limit = settings.max_job_memory.unwrap_or(0);
    let suggestion = suggest(
        Values::of(&settings),
        Room {
            total,
            cpus: machine["cpus"].as_u64().unwrap_or(0),
            job_cpus: settings.max_job_cpus,
            ceiling: settings.remote_max_slots.unwrap_or(256),
            demand: count("no_slots") > 0
                || (count("samples") > 0 && count("full_samples") * 10 >= count("samples")),
        },
        &tasks,
    );
    let listed: Vec<_> = tasks
        .iter()
        .map(|t| {
            json!({
                "image": t.image,
                "repeat_id": t.repeat_id,
                "label": t.label,
                "runs": t.runs,
                "measured": t.used.measured,
                "memory_peak_bytes": t.used.peak,
                "oom_killed": t.used.oom,
                "named_bytes": t.named,
                "wanted_bytes": t.wanted(),
                "reserved_bytes": t.reserved(limit),
            })
        })
        .collect();
    Json(json!({
        "capacity": capacity,
        "worker": worker,
        "tasks": listed,
        "fit": fit(total.saturating_sub(settings.min_free_memory), limit, &tasks),
        "suggestion": suggestion,
        "checks": {
            "docker_available": docker_available,
            "managed_mode": launcher.managed_mode().ok(),
            "shortage": machine["shortage"]["resource"],
            "memory_available_bytes": machine["memory_available_bytes"],
            "disk_free_bytes": machine["disk_free_bytes"],
            "load1": machine["load1"],
            "cpus": machine["cpus"],
        },
        "recommendation": {
            "sample_size": usage.measured,
            "memory_peak_bytes": usage.memory_peak_max,
            "suggested_max_slots": suggested,
        }
    }))
    .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;
    const G: u64 = crate::resources::GIB;

    fn task(peak: u64, measured: u64) -> Task {
        Task {
            image: "alpine".into(),
            repeat_id: None,
            label: None,
            runs: measured,
            used: Use {
                measured,
                peak: Some(peak),
                oom: 0,
            },
            named: None,
            oom_limit: None,
            whole: false,
        }
    }

    #[test]
    fn a_task_keeps_its_peak_and_a_quarter_once_it_is_known() {
        let mut used = task(G, 3).used;
        assert_eq!(used.wanted(), Some(G + G / 4));
        used.measured = 2;
        assert_eq!(used.wanted(), None, "two readings are not enough");
        used.measured = 30;
        used.oom = 1;
        assert_eq!(used.wanted(), None, "one that ran out keeps the limit");
        // A run that did nothing says little: never under 256 MiB.
        assert_eq!(task(MIB, 9).used.wanted(), Some(256 * MIB));
        // Never above the limit, and a named memory is what it is.
        assert_eq!(task(3 * G, 9).reserved(2 * G), 2 * G);
        let mut named = task(G / 4, 9);
        named.named = Some(G);
        assert_eq!(named.reserved(2 * G), G);
        // A script of a Windows server keeps its limit, and so says the page.
        let mut script = task(G, 9);
        script.whole = true;
        assert_eq!((script.wanted(), script.reserved(2 * G)), (None, 2 * G));
    }

    /// The owner's server: 6 GB, 4 slots at 1.5 GiB, tasks of 1 GB and of 2.
    #[test]
    fn six_gigabytes_with_light_and_heavy_tasks() {
        let total = 5 * G + 4 * G / 5;
        let now = Values {
            max_slots: 4,
            job_memory: Some(3 * G / 2),
            free_memory: crate::resources::server_min_free_memory(Some(total)),
        };
        assert_eq!(now.free_memory, G);
        let room = Room {
            total,
            cpus: 4,
            job_cpus: Some(1.0),
            ceiling: 256,
            demand: true,
        };
        assert_eq!(suggest(now, room, &[]), None, "nothing seen, nothing said");
        assert_eq!(suggest(now, room, &[task(G, 2)]), None);
        let mut heavy = task(3 * G / 2, 4);
        heavy.used.oom = 2;
        heavy.oom_limit = Some(3 * G / 2);
        let tasks = [task(G * 9 / 10, 40), heavy];
        let said = suggest(now, room, &tasks).unwrap();
        assert_eq!(said.max_job_memory_bytes, 2 * G);
        assert_eq!(said.fit, Fit { min: 2, max: 4 });
        // Four slots, four processors: no more, however light they are.
        assert_eq!(said.max_slots, 4);
        assert_eq!(said.reasons, ["RAISE_MEMORY_OOM"]);
        // What is there fits what was seen: nothing to change.
        let fine = suggest(now, room, &tasks[..1]).unwrap();
        assert!(fine.reasons.is_empty(), "{fine:?}");
        assert_eq!(Values::of_suggestion(&fine), now);
    }

    #[test]
    fn slots_follow_the_memory_down_and_the_demand_up() {
        let now = Values {
            max_slots: 8,
            job_memory: Some(2 * G),
            free_memory: 2 * G,
        };
        let mut room = Room {
            total: 10 * G,
            cpus: 64,
            job_cpus: Some(1.0),
            ceiling: 256,
            demand: false,
        };
        let heavy = [task(3 * G / 2, 9)];
        let fewer = suggest(now, room, &heavy).unwrap();
        assert_eq!(
            (fewer.max_slots, &fewer.reasons[..]),
            (4, &["FEWER_SLOTS"][..])
        );
        room.total = 64 * G;
        assert_eq!(suggest(now, room, &heavy).unwrap().max_slots, 8);
        room.demand = true;
        let more = suggest(now, room, &heavy).unwrap();
        assert_eq!(
            (more.max_slots, &more.reasons[..]),
            (10, &["MORE_SLOTS"][..])
        );
        room.ceiling = 9;
        assert_eq!(suggest(now, room, &heavy).unwrap().max_slots, 9);
        // A limit that would not fit the machine is never suggested.
        room.total = 4 * G;
        let mut out = task(2 * G, 9);
        out.used.oom = 1;
        out.oom_limit = Some(2 * G);
        let said = suggest(now, room, &[out]).unwrap();
        assert_eq!(said.max_job_memory_bytes, 2 * G);
    }

    impl Values {
        fn of_suggestion(s: &Suggestion) -> Self {
            Self {
                max_slots: s.max_slots,
                job_memory: Some(s.max_job_memory_bytes),
                free_memory: s.min_free_memory_bytes,
            }
        }
    }
}
