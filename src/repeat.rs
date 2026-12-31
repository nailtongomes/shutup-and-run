//! Repeats (0.2.60): a job pushed to a server with `repeat` comes back by
//! itself. When a run ends, for any reason, the server starts the same
//! request again once `after_secs` have passed (`night_after_secs` when the
//! run ended inside `night_hours`), plus up to `JITTER_PERCENT` more, so two
//! repeats pushed together drift apart. A run whose container could not even
//! be created waits as a managed container does, up to 15 minutes.
//!
//! Each run is an ordinary job: it goes through the same admission as a push
//! and has its own row, time limit and callback. What this adds is the one
//! row per repeat that keeps the request, and the pass that starts what is
//! due. A repeat due again with no slot waits, and is owed the next free
//! slot: while one waits, a push is refused `429` (`Slots::free`). There is
//! no queue of jobs from outside; what waits is at most `max_slots` repeats.
//!
//! A server's only: elsewhere a push with `repeat` is refused. The request,
//! env included, is in the history (root, mode 600) while the repeat lives,
//! and nowhere else: never in an answer, a log line or a callback.

use crate::launcher::{LaunchError, Launcher, Repeating};
use crate::lending::LendHours;
use crate::store::{JobRecord, RepeatRow, Store};
use crate::REASON_START_FAILED;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::sync::Arc;

pub const MIN_AFTER_SECS: u64 = 30;
pub const MAX_AFTER_SECS: u64 = 86_400;
/// The most a wait grows by, at random, so repeats pushed together do not
/// keep ending together.
pub const JITTER_PERCENT: u64 = 20;
/// The `next_at` of a repeat whose run has not been counted yet: not due.
pub const NOT_DUE: i64 = i64::MAX / 2;
/// A run that ended by itself in less than this found nothing to do: a
/// repeat with `yield` may give its next turn (0.2.63).
pub const IDLE_RUN_SECS: i64 = 90;
/// How long after a push was refused for lack of a slot idle repeats with
/// `yield` keep giving their turn: an orchestrator that sends every few
/// minutes finds the slot on its next send.
pub const DEMAND_SECS: i64 = 300;
/// A scheduled start missed while the server was not running is made up
/// when it comes back within this much of it, and skipped after (0.3.1):
/// a night's job does not run at noon because the server was off.
pub const MISSED_SECS: i64 = 3600;
/// The most scheduled repeats (`cron`) a server keeps. They take no slot
/// until they are due, so they are not held to `max_slots`.
pub const MAX_SCHEDULED: usize = 200;

/// `repeat` in a push.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    /// The wait after a run ends. Either this or `cron`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub after_secs: Option<u64>,
    /// 0.3.1: when it is due, on the server's clock (`src/cron.rs`), in
    /// place of a wait. Made without a run: it takes no slot until then.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub cron: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub night_hours: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub night_after_secs: Option<u64>,
    /// 0.2.63: when its last run was idle and pushes are being refused,
    /// it gives its turn to them (`yielding`), and gets it back when the
    /// job that took it ends (`lent`).
    #[serde(rename = "yield", default, skip_serializing_if = "std::ops::Not::not")]
    pub yields: bool,
}

impl Plan {
    pub fn parse(value: Value) -> Result<Self, String> {
        let plan: Plan = serde_json::from_value(value).map_err(|e| format!("repeat: {e}"))?;
        plan.check()?;
        Ok(plan)
    }

    fn check(&self) -> Result<(), String> {
        let range = MIN_AFTER_SECS..=MAX_AFTER_SECS;
        let wrong = |name: &str| {
            format!("repeat.{name} must be {MIN_AFTER_SECS} to {MAX_AFTER_SECS} seconds")
        };
        if let Some(text) = &self.cron {
            if self.after_secs.is_some() {
                return Err("repeat: after_secs or cron, not both".to_string());
            }
            if self.night_hours.is_some() || self.night_after_secs.is_some() || self.yields {
                return Err(
                    "repeat.cron says when it runs: night_hours, night_after_secs and yield go with after_secs"
                        .to_string(),
                );
            }
            return crate::cron::Cron::parse(text).map(|_| ());
        }
        match self.after_secs {
            None => return Err("repeat needs after_secs or cron".to_string()),
            Some(secs) if !range.contains(&secs) => return Err(wrong("after_secs")),
            Some(_) => {}
        }
        match (&self.night_hours, self.night_after_secs) {
            (None, None) => Ok(()),
            (Some(_), None) | (None, Some(_)) => {
                Err("repeat.night_hours and repeat.night_after_secs go together".to_string())
            }
            (Some(_), Some(secs)) if !range.contains(&secs) => Err(wrong("night_after_secs")),
            (Some(_), Some(_)) => self.night().map(|_| ()),
        }
    }

    fn night(&self) -> Result<Option<LendHours>, String> {
        self.night_hours
            .as_deref()
            .map(|text| {
                LendHours::parse(text)
                    .map_err(|e| e.replacen("lend_hours", "repeat.night_hours", 1))
            })
            .transpose()
    }

    /// The wait after a run that ended at `ended`, before its jitter: the
    /// night's inside `night_hours`, read on this machine's clock.
    pub fn wait_secs(&self, ended: i64, offset_secs: i64) -> u64 {
        match (self.night(), self.night_after_secs) {
            (Ok(Some(night)), Some(secs))
                if night.allows(crate::lending::Local::at(ended, offset_secs)) =>
            {
                secs
            }
            _ => self.after_secs.unwrap_or(MIN_AFTER_SECS),
        }
    }

    /// Its schedule, when it has one.
    pub fn schedule(&self) -> Option<crate::cron::Cron> {
        self.cron
            .as_deref()
            .and_then(|text| crate::cron::Cron::parse(text).ok())
    }
}

/// The next start of a schedule after `after`, on this machine's clock.
pub fn next_scheduled(cron: &crate::cron::Cron, after: i64) -> i64 {
    cron.next_after(after, |at| crate::lending::offset_secs(None, at))
        .unwrap_or(NOT_DUE)
}

/// Up to `JITTER_PERCENT` of `wait`, the same for the same repeat and run.
pub fn jitter(id: &str, runs: i64, wait: u64) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (id, runs).hash(&mut hasher);
    hasher.finish() % (wait * JITTER_PERCENT / 100 + 1)
}

/// The next start after `job` ended: `(failures in a row, when, whether
/// it may give that turn)`. Only a run that ended by itself, quickly, was
/// idle; a repeat that found work keeps its turn.
fn account(row: &RepeatRow, plan: &Plan, job: Option<&JobRecord>, now: i64) -> (i64, i64, bool) {
    let ended = job.and_then(|job| job.ended_at).unwrap_or(now);
    if job.is_some_and(|job| job.reason.as_deref() == Some(REASON_START_FAILED)) {
        let failures = row.failures + 1;
        return (
            failures,
            ended + crate::managed::backoff_secs(failures),
            false,
        );
    }
    // A schedule's next start after this run ended: the ones it ran over
    // are not made up (never two runs at once), no jitter, never idle.
    if let Some(cron) = plan.schedule() {
        return (0, next_scheduled(&cron, ended), false);
    }
    let idle = job.is_some_and(|job| {
        job.reason.as_deref() == Some(crate::REASON_EXITED)
            && ended.saturating_sub(job.started_at) < IDLE_RUN_SECS
    });
    let wait = plan.wait_secs(ended, crate::lending::offset_secs(None, ended));
    (
        0,
        ended + (wait + jitter(&row.id, row.runs, wait)) as i64,
        plan.yields && idle,
    )
}

/// How often a repeat looks whether its robot's folder is free (1.1.0).
const FILES_AGAIN_SECS: i64 = 30;

/// A refusal that clears by itself: the repeat stays due and is tried at
/// every pass, so it takes the first slot that frees.
fn clears(err: &LaunchError) -> bool {
    !matches!(
        err,
        LaunchError::BadRequest(_)
            | LaunchError::Forbidden
            | LaunchError::ImageNotPresent(_)
            | LaunchError::Files(_)
    )
}

/// One look at every repeat: count the runs that ended, start what is due.
pub async fn pass(launcher: &Arc<Launcher>) {
    if !launcher.settings().server {
        return;
    }
    let _one = launcher.managed_pass.lock().await;
    let store = launcher.store().clone();
    let rows = match store.repeats() {
        Ok(rows) => rows,
        Err(err) => {
            tracing::warn!(error = %err, "repeats");
            return;
        }
    };
    let mut ready = Vec::new();
    for row in rows {
        match prepare(launcher, &store, row).await {
            Ok(Some(row)) => ready.push(row),
            Ok(None) => {}
            Err(err) => tracing::warn!(error = %err, "repeats"),
        }
    }
    // Store order breaks ties. A frequently due repeat must wait behind
    // older due work when the server has fewer slots than definitions.
    ready.sort_by_key(|row| row.next_at);
    for row in ready {
        if let Err(err) = start(launcher, &store, row).await {
            tracing::warn!(error = %err, "repeats");
        }
    }
}

async fn prepare(
    launcher: &Arc<Launcher>,
    store: &Store,
    mut row: RepeatRow,
) -> Result<Option<RepeatRow>, crate::store::StoreError> {
    let Ok(plan) = serde_json::from_str::<Plan>(&row.plan) else {
        return Ok(None);
    };
    let now = launcher.now();
    let mut next_at = row.next_at;
    let mut failures = row.failures;
    let mut may_yield = row.may_yield;
    if let Some(last) = row.last_job.as_deref() {
        if row.accounted_job.as_deref() != Some(last) {
            // Docker is asked: a container that ended with nobody told is
            // closed here.
            let job = match launcher.job(last, false).await {
                Ok(Some(job)) if !job.is_finished() => return Ok(None),
                Ok(job) => job,
                // Docker did not answer: nothing is known, nothing is done.
                Err(_) => return Ok(None),
            };
            (failures, next_at, may_yield) = account(&row, &plan, job.as_ref(), now);
            if row.paused_until > 0 && row.paused_until < NOT_DUE && next_at < row.paused_until {
                next_at = plan.schedule().map_or(row.paused_until, |c| {
                    next_scheduled(&c, row.paused_until - 1)
                });
            }
            store.repeat_accounted(&row.id, last, failures, next_at, may_yield)?;
        }
    }
    // Its turn was lent to a push: it waits for that job's end, then is
    // owed the next slot and runs once before it may give its turn again.
    if let Some(lent) = row.lent_to.as_deref() {
        match launcher.job(lent, false).await {
            Ok(Some(job)) if !job.is_finished() => return Ok(None),
            Ok(_) => {
                store.repeat_returned(&row.id, now)?;
                next_at = next_at.min(now);
                may_yield = false;
            }
            Err(_) => return Ok(None),
        }
    }
    if row.paused_until > now || next_at > now {
        return Ok(None);
    }
    if let Some(cron) = plan.schedule() {
        if next_at < launcher.started_at() && now - next_at > MISSED_SECS {
            let next = next_scheduled(&cron, now);
            tracing::info!(repeat = %row.id, missed = next_at, next, "scheduled start missed while the server was not running: skipped");
            store.repeat_deferred(
                &row.id,
                "skipped a start missed while the server was not running",
                Some((failures, next)),
            )?;
            return Ok(None);
        }
    }
    if may_yield && launcher.demand() {
        let why = "gives its turn: pushes were refused for lack of a slot";
        if row.note.as_deref() != Some(why) {
            tracing::info!(repeat = %row.id, "repeat idle, gives its turn to pushes");
            store.repeat_deferred(&row.id, why, None)?;
        }
        return Ok(None);
    }
    row.next_at = next_at;
    row.failures = failures;
    Ok(Some(row))
}

async fn start(
    launcher: &Arc<Launcher>,
    store: &Store,
    row: RepeatRow,
) -> Result<(), crate::store::StoreError> {
    let now = launcher.now();
    let failures = row.failures;
    let request = serde_json::from_str::<Value>(&row.request)
        .map_err(|e| e.to_string())
        .and_then(|value| crate::api::automation::launch(value).map_err(|e| e.to_string()));
    let request = match request {
        Ok(request) => request,
        Err(err) => {
            store.repeat_deferred(
                &row.id,
                &format!("its request no longer reads: {err}"),
                Some((failures + 1, now + crate::managed::BACKOFF_CAP_SECS)),
            )?;
            return Ok(());
        }
    };
    match launcher
        .launch_repeating(request, Repeating::Run(&row.id))
        .await
    {
        Ok(job) => {
            tracing::info!(repeat = %row.id, id = %job.id, runs = row.runs + 1, "repeat started again");
        }
        Err(LaunchError::AlreadyRunning) => {}
        Err(err) => {
            let why = match &err {
                LaunchError::NoSlots { total, used, .. } => {
                    format!("no free slot ({used} of {total} in use)")
                }
                other => other.to_string(),
            };
            if row.note.as_deref() != Some(why.as_str()) {
                tracing::info!(repeat = %row.id, why = %why, "repeat due, not started yet");
            }
            // Its robot runs by another way: it looks again soon, and holds
            // no slot meanwhile, which could be for hours.
            let busy = matches!(
                err,
                LaunchError::Files(crate::robotfiles::Refusal::InUse { .. })
            );
            let retry = (!clears(&err)).then(|| {
                if busy {
                    return (failures, now + FILES_AGAIN_SECS);
                }
                let failures = failures + 1;
                (failures, now + crate::managed::backoff_secs(failures))
            });
            store.repeat_deferred(&row.id, &why, retry)?;
        }
    }
    Ok(())
}

/// `COMPUTERNAME` of a kept request's env, cleaned as a run's
/// (`launcher::job_label`): the one value of its env that goes out.
fn label_of(request: &Value) -> Option<String> {
    let env = request.get("env")?.as_object()?;
    let env: std::collections::HashMap<String, String> = env
        .iter()
        .filter_map(|(k, v)| Some((k.clone(), v.as_str()?.to_string())))
        .collect();
    crate::launcher::job_label(&env)
}

/// The last midnight on this machine's clock (`lending::offset_secs`, the
/// clock of `night_hours`), in Unix seconds.
pub fn local_midnight(now: i64) -> i64 {
    let offset = crate::lending::offset_secs(None, now);
    let local = now + offset;
    local - local.rem_euclid(86_400) - offset
}

/// A repeat as the API shows it: never its env, command or callback.
/// `demand`: pushes were refused lately, so one that may gives its turn.
pub fn view(store: &Store, row: &RepeatRow, now: i64, demand: bool) -> Value {
    let plan = serde_json::from_str::<Plan>(&row.plan).ok();
    let request = serde_json::from_str::<Value>(&row.request).unwrap_or(Value::Null);
    let last = row
        .last_job
        .as_deref()
        .and_then(|id| store.get(id).ok().flatten());
    let running = last.as_ref().is_some_and(|job| !job.is_finished());
    let lent_to = row.lent_to.as_deref().filter(|id| {
        store
            .get(id)
            .ok()
            .flatten()
            .is_some_and(|job| !job.is_finished())
    });
    let paused = row.paused_until > now;
    let state = if paused {
        "paused"
    } else if running {
        "running"
    } else if lent_to.is_some() {
        "lent"
    } else if row.next_at <= now && row.may_yield && row.lent_to.is_none() && demand {
        "yielding"
    } else if row.next_at >= NOT_DUE {
        // Ended a moment ago: the pass counts it within seconds.
        "ended"
    } else if row.next_at <= now {
        "waiting"
    } else if row.failures > 0 {
        "backoff"
    } else {
        "interval"
    };
    json!({
        "id": row.id,
        "revision": row.env_revision,
        "paused_until": (paused && row.paused_until<NOT_DUE).then_some(row.paused_until),
        "active":running,
        "metadata":request.get("metadata"),
        "stats":store.automation_history(&row.id,now,false).ok(),
        "job_key": row.job_key,
        // Its name for people (0.2.68), from the env it keeps, as a run's.
        "label": label_of(&request),
        "image": request.get("image"),
        "concurrency_key": request.get("concurrency_key"),
        // 1.1.0: its robot's folder is on this server.
        "files": request["files"] == true,
        "repeat": plan,
        "created_at": row.created_at,
        "state": state,
        "runs": row.runs,
        // 0.3.0: the runs started since midnight on this machine's clock,
        // the number people read; `runs` keeps counting for the jitter.
        "runs_today": store.repeat_runs_since(&row.id, local_midnight(now)).unwrap_or(0),
        "failures": row.failures,
        "job": last.as_ref().map(|job| job.id.clone()),
        "last_started_at": last.as_ref().map(|job| job.started_at),
        "last_ended_at": last.as_ref().and_then(|job| job.ended_at),
        "last_exit_code": last.as_ref().and_then(|job| job.exit_code),
        "last_reason": last.as_ref().and_then(|job| job.reason.clone()),
        "next_at": (!paused && !running && row.next_at < NOT_DUE).then_some(row.next_at),
        "lent_to": lent_to,
        "note": row.note,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn todays_runs_count_from_the_local_midnight() {
        let now = 1_796_906_431;
        let midnight = local_midnight(now);
        let offset = crate::lending::offset_secs(None, now);
        assert!(midnight <= now && now - midnight < 86_400);
        assert_eq!((midnight + offset).rem_euclid(86_400), 0);
        assert_eq!(local_midnight(midnight), midnight, "at midnight, that one");
        assert_eq!(local_midnight(midnight - 1), midnight - 86_400);
    }

    #[test]
    fn a_plan_is_checked_and_the_night_has_its_own_wait() {
        let plan = Plan::parse(
            json!({"after_secs": 120, "night_hours": "23-04", "night_after_secs": 900}),
        )
        .unwrap();
        // 2026-12-07 is a Monday. 22:59 UTC is day, 23:30 and 03:59 night.
        let at = |h: i64, m: i64| 1_796_601_600 + h * 3600 + m * 60;
        assert_eq!(plan.wait_secs(at(22, 59), 0), 120);
        assert_eq!(plan.wait_secs(at(23, 30), 0), 900);
        assert_eq!(plan.wait_secs(at(27, 59), 0), 900);
        assert_eq!(plan.wait_secs(at(28, 0), 0), 120);
        // On a clock 3 hours behind UTC, 02:00 UTC is 23:00 there.
        assert_eq!(plan.wait_secs(at(26, 0), -3 * 3600), 900);

        for (bad, says) in [
            (json!({"after_secs": 10}), "after_secs must be 30"),
            (json!({"after_secs": 100_000}), "after_secs must be 30"),
            (
                json!({"after_secs": 60, "night_hours": "23-04"}),
                "go together",
            ),
            (
                json!({"after_secs": 60, "night_after_secs": 600}),
                "go together",
            ),
            (
                json!({"after_secs": 60, "night_hours": "25-04", "night_after_secs": 600}),
                "repeat.night_hours",
            ),
            (json!({"after_secs": 60, "every": 3}), "unknown field"),
            (
                json!({"after_secs": 60, "night_hours": "23-04", "night_after_secs": 5}),
                "night_after_secs must be",
            ),
        ] {
            let err = Plan::parse(bad.clone()).unwrap_err();
            assert!(err.contains(says), "{bad}: {err}");
        }
    }

    /// 0.2.63: only a run that ended by itself in under `IDLE_RUN_SECS`
    /// was idle, and only a repeat with `yield` may give its turn then.
    #[test]
    fn only_an_idle_run_of_a_repeat_with_yield_may_give_its_turn() {
        let yields = Plan::parse(json!({"after_secs": 60, "yield": true})).unwrap();
        let keeps = Plan::parse(json!({"after_secs": 60})).unwrap();
        assert!(yields.yields && !keeps.yields);
        // Written back as it came: `yield` only when true.
        assert_eq!(
            serde_json::to_value(&keeps).unwrap(),
            json!({"after_secs": 60})
        );
        assert_eq!(
            serde_json::to_value(&yields).unwrap(),
            json!({"after_secs": 60, "yield": true})
        );
        let err = Plan::parse(json!({"after_secs": 60, "yield": "yes"})).unwrap_err();
        assert!(err.contains("repeat:"), "{err}");

        let row = RepeatRow {
            paused_until: 0,
            env_revision: 0,
            env_edit_id: None,
            id: "r".into(),
            job_key: None,
            request: "{}".into(),
            plan: "{}".into(),
            created_at: 0,
            runs: 1,
            failures: 0,
            last_job: Some("j".into()),
            accounted_job: None,
            next_at: NOT_DUE,
            note: None,
            lent_to: None,
            may_yield: false,
        };
        let run = |secs: i64, reason: &str| JobRecord {
            image_id: None,
            id: "j".into(),
            image: "worker".into(),
            job_key: None,
            started_at: 1_000,
            ended_at: Some(1_000 + secs),
            exit_code: Some(0),
            reason: Some(reason.into()),
            callback_url: None,
            logs: None,
            oom_killed: false,
            cpu_ms: None,
            memory_peak: None,
            network_bytes: None,
            disk_bytes: None,
            pull: None,
            run_mark: None,
        };
        let may = |plan: &Plan, job: JobRecord| account(&row, plan, Some(&job), 5_000).2;
        assert!(may(&yields, run(40, crate::REASON_EXITED)));
        assert!(may(&yields, run(IDLE_RUN_SECS - 1, crate::REASON_EXITED)));
        assert!(
            !may(&yields, run(IDLE_RUN_SECS, crate::REASON_EXITED)),
            "it worked"
        );
        assert!(!may(&yields, run(10, crate::REASON_TIMEOUT)));
        assert!(!may(&yields, run(10, crate::REASON_LAUNCHER)));
        assert!(!may(&yields, run(10, REASON_START_FAILED)));
        assert!(
            !may(&keeps, run(40, crate::REASON_EXITED)),
            "no yield, no giving"
        );
    }

    #[test]
    fn the_jitter_stays_within_a_fifth_and_differs_between_repeats() {
        let a: Vec<u64> = (0..50).map(|run| jitter("aaaa", run, 300)).collect();
        let b: Vec<u64> = (0..50).map(|run| jitter("bbbb", run, 300)).collect();
        assert!(a.iter().chain(&b).all(|j| *j <= 60));
        assert_ne!(a, b);
        assert_eq!(jitter("aaaa", 3, 300), jitter("aaaa", 3, 300));
        assert_eq!(jitter("aaaa", 3, 0), 0);
    }
}
