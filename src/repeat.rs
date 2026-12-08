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

/// `repeat` in a push.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Plan {
    pub after_secs: u64,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub night_hours: Option<String>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub night_after_secs: Option<u64>,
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
        if !range.contains(&self.after_secs) {
            return Err(wrong("after_secs"));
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
            _ => self.after_secs,
        }
    }
}

/// Up to `JITTER_PERCENT` of `wait`, the same for the same repeat and run.
pub fn jitter(id: &str, runs: i64, wait: u64) -> u64 {
    use std::hash::{Hash, Hasher};
    let mut hasher = std::collections::hash_map::DefaultHasher::new();
    (id, runs).hash(&mut hasher);
    hasher.finish() % (wait * JITTER_PERCENT / 100 + 1)
}

/// The next start after `job` ended: `(failures in a row, when)`.
fn account(row: &RepeatRow, plan: &Plan, job: Option<&JobRecord>, now: i64) -> (i64, i64) {
    let ended = job.and_then(|job| job.ended_at).unwrap_or(now);
    if job.is_some_and(|job| job.reason.as_deref() == Some(REASON_START_FAILED)) {
        let failures = row.failures + 1;
        return (failures, ended + crate::managed::backoff_secs(failures));
    }
    let wait = plan.wait_secs(ended, crate::lending::offset_secs(None, ended));
    (0, ended + (wait + jitter(&row.id, row.runs, wait)) as i64)
}

/// A refusal that clears by itself: the repeat stays due and is tried at
/// every pass, so it takes the first slot that frees.
fn clears(err: &LaunchError) -> bool {
    !matches!(
        err,
        LaunchError::BadRequest(_) | LaunchError::Forbidden | LaunchError::ImageNotPresent(_)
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
    for row in rows {
        if let Err(err) = one(launcher, &store, row).await {
            tracing::warn!(error = %err, "repeats");
        }
    }
}

async fn one(
    launcher: &Arc<Launcher>,
    store: &Store,
    row: RepeatRow,
) -> Result<(), crate::store::StoreError> {
    let Ok(plan) = serde_json::from_str::<Plan>(&row.plan) else {
        return Ok(());
    };
    let now = launcher.now();
    let mut next_at = row.next_at;
    let mut failures = row.failures;
    if let Some(last) = row.last_job.as_deref() {
        if row.accounted_job.as_deref() != Some(last) {
            // Docker is asked: a container that ended with nobody told is
            // closed here.
            let job = match launcher.job(last, false).await {
                Ok(Some(job)) if !job.is_finished() => return Ok(()),
                Ok(job) => job,
                // Docker did not answer: nothing is known, nothing is done.
                Err(_) => return Ok(()),
            };
            (failures, next_at) = account(&row, &plan, job.as_ref(), now);
            store.repeat_accounted(&row.id, last, failures, next_at)?;
        }
    }
    if next_at > now {
        return Ok(());
    }
    let request = serde_json::from_str::<Value>(&row.request)
        .map_err(|e| e.to_string())
        .and_then(|value| crate::api::launch_request_from_value(value).map_err(|e| e.to_string()));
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
            let retry = (!clears(&err)).then(|| {
                let failures = failures + 1;
                (failures, now + crate::managed::backoff_secs(failures))
            });
            store.repeat_deferred(&row.id, &why, retry)?;
        }
    }
    Ok(())
}

/// A repeat as the API shows it: never its env, command or callback.
pub fn view(store: &Store, row: &RepeatRow, now: i64) -> Value {
    let plan = serde_json::from_str::<Plan>(&row.plan).ok();
    let request = serde_json::from_str::<Value>(&row.request).unwrap_or(Value::Null);
    let last = row
        .last_job
        .as_deref()
        .and_then(|id| store.get(id).ok().flatten());
    let running = last.as_ref().is_some_and(|job| !job.is_finished());
    let state = if running {
        "running"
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
        "job_key": row.job_key,
        "image": request.get("image"),
        "concurrency_key": request.get("concurrency_key"),
        "repeat": plan,
        "created_at": row.created_at,
        "state": state,
        "runs": row.runs,
        "failures": row.failures,
        "job": last.as_ref().map(|job| job.id.clone()),
        "last_started_at": last.as_ref().map(|job| job.started_at),
        "last_ended_at": last.as_ref().and_then(|job| job.ended_at),
        "last_exit_code": last.as_ref().and_then(|job| job.exit_code),
        "last_reason": last.as_ref().and_then(|job| job.reason.clone()),
        "next_at": (!running && row.next_at < NOT_DUE).then_some(row.next_at),
        "note": row.note,
    })
}

#[cfg(test)]
mod tests {
    use super::*;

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
