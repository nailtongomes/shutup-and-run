//! **Update when empty** (0.3.15): the servers the person chose, one at a
//! time. A busy one is paused, waited for, updated and resumed; the first
//! that fails ends the list. **Restart when empty** (0.4.1) is the same
//! list, for the machine of a Windows server. Kept in `updates.json`, so a monitor that
//! restarts goes on, and never leaves a server paused behind it.

use super::*;
use serde::Serialize;

const FILE: &str = "updates.json";
const TICK_SECS: u64 = 5;
/// The longest a server is held paused for its jobs to end: the default
/// `max_timeout_secs` of a job.
const EMPTY_SECS: i64 = 6 * 3600;
/// The longest an update may take before it counts as failed. The server's
/// own hold on new jobs is over by then.
const UPDATE_SECS: i64 = 15 * 60;
/// The same for a restart, which may install Windows' updates on its way.
const RESTART_SECS: i64 = 45 * 60;
/// How long a server, or github.com from it, may not answer.
const TROUBLE_SECS: i64 = 5 * 60;

/// Why a machine was not restarted, each with its next step.
const RESTART_CODES: [&str; 3] = [
    crate::restart::OFF,
    crate::restart::REFUSED,
    crate::ready::NO_AUTOLOGON,
];

#[derive(Clone, Copy, Debug, Serialize, Deserialize, PartialEq)]
#[serde(rename_all = "snake_case")]
pub(super) enum Phase {
    /// Its turn has not come.
    Queued,
    /// Asked, and its jobs have not ended.
    Emptying,
    Updating,
    Done,
    /// It already ran the newest release.
    Current,
    /// It cannot update itself when asked; the list goes on.
    Skipped,
    Failed,
    /// The person stopped it, resumed the server or took it off the list.
    Cancelled,
    /// Not started: one before it failed.
    Left,
}

impl Phase {
    fn active(self) -> bool {
        matches!(self, Phase::Queued | Phase::Emptying | Phase::Updating)
    }
}

#[derive(Clone, Debug, Serialize, Deserialize)]
pub(super) struct Step {
    server: String,
    /// `Server::identity`: another machine under that name is not touched.
    binding: String,
    phase: Phase,
    /// The machine is restarted, not updated.
    #[serde(default)]
    restart: bool,
    since: i64,
    /// Paused by this list, so resumed by it, and when.
    paused_at: Option<i64>,
    /// Not answering, or not reaching github.com, since.
    trouble_since: Option<i64>,
    /// The release and the last failure it had when the update began.
    from: Option<String>,
    failed_before: Option<i64>,
    target: Option<String>,
    why: Option<String>,
}

pub(super) fn read(dir: &Path) -> Vec<Step> {
    std::fs::read_to_string(dir.join(FILE))
        .ok()
        .and_then(|text| serde_json::from_str(&text).ok())
        .unwrap_or_default()
}

/// What one look at a server found to do.
enum Found {
    Nothing,
    /// Its jobs run, and somebody paused it before.
    Busy,
    /// Its jobs run, and it is paused now.
    Paused,
    Started(Option<String>),
    Ended(Phase, Option<String>),
    /// No answer to go by: again, until `TROUBLE_SECS`.
    Trouble(String),
}

impl Monitor {
    pub(super) fn rollout_view(&self) -> Value {
        let steps = self.rollout.lock().expect("rollout");
        steps
            .iter()
            .map(|s| {
                json!({
                    "server": s.server,
                    "phase": s.phase,
                    "restart": s.restart,
                    "since": s.since,
                    "paused": s.paused_at.is_some(),
                    "from": s.from,
                    "target": s.target,
                    "why": s.why,
                    "hint": s.why.as_deref()
                        .filter(|why| RESTART_CODES.contains(why))
                        .map(crate::hints::hint),
                })
            })
            .collect()
    }

    /// Whether the monitor is updating or restarting that server now, or
    /// waits to: it pauses the server and resumes it by itself.
    pub(crate) fn rollout_active(&self, server: &str) -> bool {
        let steps = self.rollout.lock().expect("rollout");
        steps.iter().any(|s| s.server == server && s.phase.active())
    }

    fn rollout_change<T>(&self, change: impl FnOnce(&mut Vec<Step>) -> T) -> T {
        let mut steps = self.rollout.lock().expect("rollout");
        let out = change(&mut steps);
        let text = serde_json::to_string(&*steps).expect("steps") + "\n";
        if let Err(e) = write_private(&self.dir, FILE, &text) {
            tracing::warn!("{e}");
        }
        out
    }

    pub async fn run_rollout(self: Arc<Self>) {
        loop {
            self.rollout_tick(crate::status::now_unix()).await;
            tokio::time::sleep(Duration::from_secs(TICK_SECS)).await;
        }
    }

    /// One look: what ended is resumed, and the first that has not ended
    /// goes on.
    pub(super) async fn rollout_tick(&self, now: i64) {
        let steps = self.rollout.lock().expect("rollout").clone();
        for step in steps.iter().filter(|s| !s.phase.active()) {
            if step.paused_at.is_some() {
                self.rollout_resume(step).await;
            }
        }
        let Some(step) = steps.iter().find(|s| s.phase.active()) else {
            return;
        };
        let found = self.rollout_look(step, now).await;
        self.rollout_apply(step, found, now);
    }

    fn rollout_same(&self, step: &Step) -> bool {
        self.server(&step.server)
            .is_some_and(|s| s.identity() == step.binding)
    }

    async fn rollout_resume(&self, step: &Step) {
        let resumed = !self.rollout_same(step)
            || matches!(
                self.call_json(
                    &step.server,
                    reqwest::Method::POST,
                    "/v1/drain",
                    Some(json!({"draining": false})),
                )
                .await,
                Ok((200, _))
            );
        if resumed {
            self.rollout_change(|steps| {
                if let Some(s) = steps.iter_mut().find(|s| s.server == step.server) {
                    s.paused_at = None;
                }
            });
            self.wake.notify_one();
        }
    }

    async fn rollout_look(&self, step: &Step, now: i64) -> Found {
        if !self.rollout_same(step) {
            return Found::Ended(Phase::Cancelled, None);
        }
        let reading = self.last_reading(&step.server);
        // Only a reading made after what is waited for says how it went.
        let after = |at: i64| {
            reading
                .as_ref()
                .filter(|r| r.answers && r.ok_at.is_some_and(|ok| ok > at))
                .and_then(|r| r.health.as_ref())
        };
        // The machine started after `at`, by its own uptime: no clock of the
        // two is compared with the other's.
        let started_after = |at: i64| {
            let up = after(at).and_then(|h| h["uptime_secs"].as_i64());
            let read = reading.as_ref().and_then(|r| r.ok_at);
            up.zip(read).is_some_and(|(up, read)| up < read - at)
        };
        if step.phase == Phase::Updating && step.restart {
            if started_after(step.since) {
                return Found::Ended(Phase::Done, None);
            }
            if now - step.since > RESTART_SECS {
                return Found::Ended(Phase::Failed, Some("NOT_BACK".into()));
            }
            return Found::Nothing;
        }
        if step.phase == Phase::Updating {
            let health = after(step.since);
            let version = health.and_then(|h| h["version"].as_str());
            let upgrading = health.is_some_and(|h| h["upgrading"] == true);
            let new = match &step.from {
                Some(from) => version.is_some_and(|v| v != from),
                None => version.is_some() && version == step.target.as_deref(),
            };
            if new && !upgrading {
                return Found::Ended(Phase::Done, None);
            }
            if let Some(h) = health.filter(|_| !upgrading) {
                let failed = h["upgrade_failed_at"].as_i64();
                if failed.is_some() && failed != step.failed_before {
                    let why = h["upgrade_failed_why"].as_str().map(str::to_string);
                    return Found::Ended(Phase::Failed, why);
                }
            }
            if now - step.since > UPDATE_SECS {
                return Found::Ended(Phase::Failed, Some("TIMEOUT".into()));
            }
            return Found::Nothing;
        }
        if step.phase == Phase::Emptying {
            if let Some(h) = step.paused_at.and_then(after) {
                if h["draining"] == false {
                    return Found::Ended(Phase::Cancelled, Some("RESUMED".into()));
                }
            }
            if now - step.since > EMPTY_SECS {
                return Found::Ended(Phase::Failed, Some("NOT_EMPTY".into()));
            }
            // Jobs still run at the last reading: nothing to ask yet.
            if step.trouble_since.is_none()
                && after(step.since).is_none_or(|h| h["slots_used"].as_i64() != Some(0))
            {
                return Found::Nothing;
            }
        }
        // Asked before, by an ask whose answer did not arrive, and it did
        // restart: not a second time.
        if step.restart && step.trouble_since.is_some_and(started_after) {
            return Found::Ended(Phase::Done, None);
        }
        let post = reqwest::Method::POST;
        let path = if step.restart {
            "/v1/restart"
        } else {
            "/v1/upgrade"
        };
        let (status, answer) = match self.call_json(&step.server, post.clone(), path, None).await {
            Ok(answered) => answered,
            Err(e) => return Found::Trouble(e),
        };
        let latest = answer["latest"].as_str().map(str::to_string);
        match (status, answer["code"].as_str()) {
            (202, _) => Found::Started(latest),
            // Asked before, by an ask whose answer did not arrive.
            (_, Some("UPGRADE_RUNNING")) => Found::Started(None),
            (200, _) => Found::Ended(Phase::Current, None),
            (_, Some(code)) if RESTART_CODES.contains(&code) => {
                Found::Ended(Phase::Failed, Some(code.to_string()))
            }
            (404 | 405 | 501, _) | (_, Some("UPGRADE_UNAVAILABLE")) => {
                let why = answer["error"].as_str().unwrap_or("OLD").to_string();
                Found::Ended(Phase::Skipped, Some(why))
            }
            (_, Some("UPGRADE_UNKNOWN")) => {
                Found::Trouble(answer["error"].as_str().unwrap_or_default().to_string())
            }
            (_, Some("JOBS_RUNNING")) => {
                let paused = reading
                    .as_ref()
                    .and_then(|r| r.health.as_ref())
                    .is_some_and(|h| h["draining"] == true);
                // Paused by the person before: it stays theirs to resume.
                if paused || step.paused_at.is_some() {
                    return Found::Busy;
                }
                let drain = Some(json!({"draining": true}));
                match self.call_json(&step.server, post, "/v1/drain", drain).await {
                    Ok((200, _)) => Found::Paused,
                    Ok((status, _)) => Found::Trouble(format!("HTTP {status}")),
                    Err(e) => Found::Trouble(e),
                }
            }
            _ => Found::Ended(Phase::Failed, Some(format!("HTTP {status}"))),
        }
    }

    fn rollout_apply(&self, step: &Step, found: Found, now: i64) {
        if matches!(found, Found::Nothing) {
            return;
        }
        let health = self.last_reading(&step.server).and_then(|r| r.health);
        let started = matches!(found, Found::Started(_));
        let moved = self.rollout_change(|steps| {
            let Some(at) = steps.iter().position(|s| s.server == step.server) else {
                return false;
            };
            let s = &mut steps[at];
            let was = s.phase;
            // Stopped by the person while this look was on its way: what was
            // done to the server still counts, the rest does not.
            let stopped = !s.phase.active();
            let to = |s: &mut Step, phase: Phase| {
                if s.phase != phase {
                    s.phase = phase;
                    s.since = now;
                }
            };
            match found {
                Found::Nothing => {}
                Found::Paused => {
                    s.paused_at = Some(now);
                    s.trouble_since = None;
                    if !stopped {
                        to(s, Phase::Emptying);
                    }
                }
                Found::Started(target) => {
                    let health = health.unwrap_or_default();
                    s.from = health["version"].as_str().map(str::to_string);
                    s.failed_before = health["upgrade_failed_at"].as_i64();
                    s.target = target;
                    s.trouble_since = None;
                    to(s, Phase::Updating);
                }
                _ if stopped => {}
                Found::Busy => {
                    s.trouble_since = None;
                    to(s, Phase::Emptying);
                }
                Found::Trouble(why) => {
                    let since = *s.trouble_since.get_or_insert(now);
                    if now - since > TROUBLE_SECS {
                        s.why = Some(why);
                        to(s, Phase::Failed);
                    }
                }
                Found::Ended(phase, why) => {
                    s.why = why;
                    to(s, phase);
                }
            }
            if steps[at].phase == Phase::Failed && !stopped {
                for s in steps.iter_mut().filter(|s| s.phase.active()) {
                    s.phase = Phase::Left;
                    s.since = now;
                }
            }
            steps[at].phase != was
        });
        if started {
            let mut observe = self.observe.lock().expect("observe");
            observe.update_asked(&step.server, now);
        }
        // Read again soon: a phase waits for a reading made after it began.
        if moved {
            self.wake.notify_one();
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct RolloutForm {
    names: Vec<String>,
    #[serde(default)]
    restart: bool,
}

/// `POST /api/rollout`: these servers, one at a time, after the ones that
/// already wait.
pub(super) async fn start(
    State(monitor): State<Arc<Monitor>>,
    Json(form): Json<RolloutForm>,
) -> Response {
    let mut chosen = Vec::new();
    for name in &form.names {
        let Some(server) = monitor.server(name) else {
            return refused(StatusCode::NOT_FOUND, format!("no server named {name:?}"));
        };
        chosen.push(server);
    }
    if chosen.is_empty() {
        return refused(StatusCode::BAD_REQUEST, "no server named");
    }
    let now = crate::status::now_unix();
    monitor.rollout_change(|steps| {
        // The list before, when it ended, gives its place to this one.
        if !steps.iter().any(|s| s.phase.active()) {
            steps.retain(|s| s.paused_at.is_some());
        }
        for server in chosen {
            let before = steps.iter().position(|s| s.server == server.name);
            if before.is_some_and(|i| steps[i].phase.active()) {
                continue;
            }
            // Still to be resumed: the pause stays this list's.
            let paused_at = before.and_then(|i| steps.remove(i).paused_at);
            steps.push(Step {
                binding: server.identity(),
                server: server.name,
                phase: Phase::Queued,
                restart: form.restart,
                since: now,
                paused_at,
                trouble_since: None,
                from: None,
                failed_before: None,
                target: None,
                why: None,
            });
        }
    });
    Json(json!({"ok": true, "updates": monitor.rollout_view()})).into_response()
}

/// `POST /api/rollout/stop`: nothing more is started, and a server waiting
/// to empty is resumed; an update that began goes to its end. With nothing
/// left to stop, the list is cleared from the page.
pub(super) async fn stop(State(monitor): State<Arc<Monitor>>) -> Response {
    let now = crate::status::now_unix();
    monitor.rollout_change(|steps| {
        if !steps.iter().any(|s| s.phase.active()) {
            steps.retain(|s| s.paused_at.is_some());
        }
        for s in steps.iter_mut() {
            if matches!(s.phase, Phase::Queued | Phase::Emptying) {
                s.phase = Phase::Cancelled;
                s.since = now;
            }
        }
    });
    Json(json!({"ok": true, "updates": monitor.rollout_view()})).into_response()
}

#[cfg(test)]
mod tests;
