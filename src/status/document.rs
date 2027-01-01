//! `status.json`: what it holds, and the line of it in the log.

use super::*;

/// What the page and the file both describe. `slots_*` is None when Docker
/// did not answer.
pub struct Live {
    pub slots_used: Option<u64>,
    pub slots_total: Option<u64>,
    pub draining: bool,
    /// When a pause for a while ends by itself.
    pub paused_until: Option<i64>,
    pub job_ids: Vec<String>,
    /// Jobs whose image is downloading: id, bytes so far, size known so far.
    pub pulling: Vec<(String, u64, u64)>,
    /// What memory keeps from starting, and how long it did.
    pub memory: crate::memory::View,
    pub last_job_at: Option<i64>,
    pub last_job_error: Option<String>,
    pub docker_error: Option<String>,
    pub last: Option<JobRecord>,
    /// Why the last poll failed. None when it was answered or nothing is polled.
    pub poll_error: Option<String>,
    /// The last request sent to the poll URL: when, and how it ended.
    pub last_poll: Option<(i64, &'static str)>,
    /// Why no new job starts right now, though a slot is free: low memory
    /// or disk. None when a job could start.
    pub waiting_for: Option<String>,
    pub limits: Limits,
    pub config_warning: Option<String>,
    pub computer: Computer,
    pub safety: crate::safety::Report,
    /// True while the machine runs its own managed containers and takes no
    /// job from outside.
    pub managed_mode: bool,
    pub managed: Vec<crate::managed::View>,
}

/// Readings for the page's "Computer resources". On Windows `host` is the
/// PC, from the supervisor, and the rest is the WSL2 VM the service runs in.
#[derive(Clone, Debug, Default)]
pub struct Computer {
    pub host: Option<crate::host::Feed>,
    pub cpus: Option<u64>,
    pub memory_total: Option<u64>,
    pub memory_available: Option<u64>,
    pub min_idle_secs: u64,
    /// `waiting_for` is the idle wait, not memory or disk.
    pub user_active: bool,
    /// Outside `lend_hours`, a low battery, or a presentation.
    pub hold: Option<crate::lending::Hold>,
    /// `lend_hours` as written. None: at any time.
    pub lend_hours: Option<String>,
    /// The time on the clock `lend_hours` is read on: `wed 18:30, UTC-03:00`.
    pub clock: String,
    pub delivery: crate::store::Delivery,
    /// The last daily pass over images no job used for 30 days.
    pub cleanup: Option<crate::store::Cleanup>,
}

impl Computer {
    pub fn read(launcher: &Launcher, machine: &crate::safety::Readings) -> Self {
        Self {
            host: machine.host.or_else(crate::host::current),
            cpus: machine.inner.cpus,
            memory_total: machine.inner.memory_total,
            memory_available: machine.inner.memory_available,
            min_idle_secs: launcher.settings().min_idle_secs,
            user_active: launcher.shortage().is_none() && launcher.user_active().is_some(),
            hold: launcher.lending_hold(),
            lend_hours: launcher
                .settings()
                .lend_hours
                .as_ref()
                .map(|h| h.text.clone()),
            clock: crate::lending::clock(machine.host.or_else(crate::host::current), now_unix()),
            delivery: launcher.delivery(),
            cleanup: launcher.last_cleanup(),
        }
    }
}

/// The resource limits in force, defaults filled in. No secret is in here.
#[derive(Clone, Debug, Default, PartialEq, serde::Serialize, serde::Deserialize)]
pub struct Limits {
    /// `shared-pc`, `server` or `none`.
    pub profile: String,
    /// Per job: the most it may ask for, and what it gets when it asks for
    /// nothing. Null: no limit.
    pub max_job_cpus: Option<f64>,
    pub max_job_memory_bytes: Option<u64>,
    /// Below these a new job waits. Zero: not checked.
    pub min_free_memory_bytes: u64,
    pub min_free_disk_bytes: u64,
    /// Where each memory figure came from when the config does not set it:
    /// `profile` (the profile's default) or `half_of_machine` (a machine
    /// too small for it gets half of its memory). Absent: the config set it.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub max_job_memory_default: Option<crate::resources::MemoryDefault>,
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub min_free_memory_default: Option<crate::resources::MemoryDefault>,
}

impl Limits {
    pub fn of(settings: &crate::config::Settings) -> Self {
        Self {
            profile: if settings.shared_pc {
                crate::config::PROFILE_SHARED_PC
            } else if settings.server {
                crate::config::PROFILE_SERVER
            } else {
                crate::config::PROFILE_NONE
            }
            .to_string(),
            max_job_cpus: settings.max_job_cpus,
            max_job_memory_bytes: settings.max_job_memory,
            min_free_memory_bytes: settings.min_free_memory,
            min_free_disk_bytes: settings.min_free_disk,
            max_job_memory_default: settings.max_job_memory_default,
            min_free_memory_default: settings.min_free_memory_default,
        }
    }

    /// Why a memory figure is what it is, after the figure, in English or
    /// Portuguese: empty when the config set it.
    pub(crate) fn memory_note(
        &self,
        default: Option<crate::resources::MemoryDefault>,
        lang: Lang,
    ) -> String {
        use crate::resources::{human, MemoryDefault, SHARED_PC_MEMORY};
        match default {
            None => String::new(),
            Some(MemoryDefault::Profile) => format!(
                " ({} {})",
                lang.t("default of the profile", "padrão do perfil"),
                self.profile
            ),
            Some(MemoryDefault::HalfOfMachine) => format!(
                " ({} {})",
                lang.t(
                    "half of this machine's memory: it has less than",
                    "metade da memória desta máquina: ela tem menos de"
                ),
                human(2 * SHARED_PC_MEMORY)
            ),
        }
    }

    /// One line for the doctor and `status`.
    pub fn line(&self) -> String {
        use crate::resources::human;
        let or_none = |text: Option<String>| text.unwrap_or_else(|| "no limit".to_string());
        let or_off = |bytes: u64| match bytes {
            0 => "not checked".to_string(),
            bytes => human(bytes),
        };
        format!(
            "profile {}; per job: cpu {}, memory {}{}; a new job needs free memory {}{}, free disk {}",
            self.profile,
            or_none(self.max_job_cpus.map(|c| c.to_string())),
            or_none(self.max_job_memory_bytes.map(human)),
            self.memory_note(self.max_job_memory_default, Lang::En),
            or_off(self.min_free_memory_bytes),
            self.memory_note(self.min_free_memory_default, Lang::En),
            or_off(self.min_free_disk_bytes),
        )
    }
}

impl Live {
    pub fn slots_for_page(&self) -> Option<(usize, usize)> {
        Some((self.slots_used? as usize, self.slots_total? as usize))
    }

    /// State, slots, jobs, and the last error. `updated_at` is not part of it,
    /// so a heartbeat still rewrites the file on the interval.
    pub fn signature(&self) -> String {
        format!(
            "{}|{:?}|{:?}|{}|{}|{:?}|{:?}|{:?}|{}|{:?}",
            self.state(false),
            self.slots_used,
            self.slots_total,
            self.draining,
            self.job_ids.join(","),
            self.last_job_at,
            self.last_error(false, None),
            self.poll_error,
            // Not the text: its byte counts change every second.
            self.waiting_for.is_some() || self.memory.need.is_some(),
            self.computer.delivery
        ) + &self.safety.signature()
            + &format!("|{}", self.managed_mode)
            + &self
                .managed
                .iter()
                .map(|m| {
                    format!(
                        "|{}:{}:{}:{}",
                        m.definition.name, m.state, m.enabled, m.failures
                    )
                })
                .collect::<String>()
            + &crate::reach::signature()
    }

    pub fn state(&self, stopped: bool) -> &'static str {
        worker_state(
            self.docker_error.is_some(),
            self.draining,
            self.slots_used.unwrap_or(0) as usize,
            stopped,
        )
    }

    pub fn last_error(&self, stopped: bool, failed: Option<&str>) -> Option<String> {
        if let Some(msg) = failed {
            return Some(one_line(msg));
        }
        if stopped {
            return None;
        }
        self.docker_error
            .as_deref()
            .or(self.last_job_error.as_deref())
            .map(one_line)
    }
}

/// `active` while a job holds a slot, `idle` when none does, `draining` when
/// new work is refused, `failed` when Docker (or the whole service) is down,
/// `stopped` after a graceful stop.
pub fn worker_state(
    docker_down: bool,
    draining: bool,
    slots_used: usize,
    stopped: bool,
) -> &'static str {
    if stopped {
        "stopped"
    } else if docker_down {
        "failed"
    } else if draining {
        "draining"
    } else if slots_used > 0 {
        "active"
    } else {
        "idle"
    }
}

pub fn job_error(job: &JobRecord) -> Option<String> {
    if !job.is_finished() {
        return None;
    }
    let bad_code = job.exit_code.unwrap_or(0) != 0;
    let bad_reason = job.reason.as_deref().is_some_and(|r| r != "exited");
    if !bad_code && !bad_reason {
        return None;
    }
    let reason = job.reason.as_deref().unwrap_or("exited");
    Some(match job.exit_code {
        Some(code) => format!("{reason} exit {code}"),
        None => reason.to_string(),
    })
}

pub(super) fn memory_json(memory: &crate::memory::View) -> serde_json::Value {
    serde_json::json!({
        "short_of": memory.need.map(|n| n.place),
        "to_free_bytes": memory.need.map(|n| n.to_free_bytes),
        "waiting_since": memory.waiting_since.map(unix_to_iso),
        "waited_today_secs": memory.waited_today_secs,
        "waited_week_secs": memory.waited_week_secs,
        "short_hours": memory.short_hours.as_ref().map(|h| &h.when),
        "suggested_lend_hours": memory.short_hours.as_ref().and_then(|h| h.suggested_lend_hours.as_ref()),
    })
}

#[derive(serde::Serialize)]
pub(super) struct FileBody<'a> {
    pub(super) state: &'a str,
    pub(super) slots_total: Option<u64>,
    pub(super) slots_used: Option<u64>,
    pub(super) job_ids: &'a [String],
    /// The jobs among them still downloading their image: the bytes so far
    /// and the size of the layers known so far. Not part of what makes the
    /// file rewritten at once, so it is at most 30 seconds old.
    pub(super) pulling: Vec<serde_json::Value>,
    pub(super) last_job_at: Option<String>,
    pub(super) last_error: Option<String>,
    pub(super) poll_error: Option<String>,
    /// The last request to the poll URL. Null until one was sent: nothing
    /// is polled, or the worker is full, paused or short of memory.
    pub(super) last_poll_at: Option<String>,
    /// `task`, `nothing`, `task_rejected`, `not_approved` or `error`.
    pub(super) last_poll_status: Option<&'a str>,
    pub(super) waiting_for: Option<&'a str>,
    /// When a pause for a while ends by itself. Null for no pause, or one
    /// until someone resumes.
    pub(super) paused_until: Option<String>,
    /// When the machine lends itself: `lend_hours`, the time on the clock it
    /// is read on (`wed 18:30, UTC-03:00`), the wait there is now
    /// (`OUTSIDE_LEND_HOURS`, `BATTERY_LOW`, `USER_PRESENTING`,
    /// `METERED_NETWORK`), when the next window opens (`resumes_at`), and the
    /// battery's charge while a Windows PC runs on it and jobs still start.
    pub(super) lending: serde_json::Value,
    /// Memory: how much to free before the next job (`short_of`, `pc`,
    /// `wsl2` or `machine`, and `to_free_bytes`), since when and how long
    /// new jobs waited for it, and the hours it ran short in 7 days. Never
    /// which programs hold it: that stays on the page.
    pub(super) memory: serde_json::Value,
    /// The last daily pass over images no job used for 30 days: when, how
    /// many it removed and about how much disk it gave back. Null before
    /// the first.
    pub(super) cleanup: serde_json::Value,
    /// Interrupted jobs and callbacks not answered, over the history.
    pub(super) callbacks: &'a crate::store::Delivery,
    /// Whether a new job may start for the sake of this computer's owner:
    /// the level, why, the owner's authorization, and the last incidents.
    pub(super) safety: &'a crate::safety::Report,
    /// `jobs`: work comes from the poll URL and the API. `managed`: the
    /// worker starts its own containers and takes nothing from outside.
    pub(super) mode: &'a str,
    /// The managed containers: name, policy, state, the last run. Never
    /// their env or secrets.
    pub(super) managed: Vec<serde_json::Value>,
    pub(super) limits: &'a Limits,
    /// Reached through the operator's relay (0.2.50): its address, the URL
    /// the monitor uses, and whether it is connected. Null without `reach`.
    pub(super) reach: serde_json::Value,
    pub(super) config_warning: Option<String>,
    pub(super) version: &'a str,
    pub(super) pid: u32,
    /// When this process started. It changes when the service restarts on a
    /// new config, which keeps the pid.
    pub(super) started_at: String,
    pub(super) updated_at: String,
}

pub fn document(live: &Live, now_unix: i64, stopped: bool, failed: Option<&str>) -> Vec<u8> {
    let err = live.last_error(stopped, failed);
    let body = FileBody {
        state: if failed.is_some() {
            "failed"
        } else {
            live.state(stopped)
        },
        slots_total: live.slots_total,
        slots_used: live.slots_used,
        job_ids: &live.job_ids,
        pulling: live
            .pulling
            .iter()
            .map(|(id, done, total)| {
                serde_json::json!({"id": id, "done_bytes": done, "total_bytes": total})
            })
            .collect(),
        last_job_at: live.last_job_at.map(unix_to_iso),
        last_error: err,
        poll_error: live.poll_error.as_deref().map(one_line),
        last_poll_at: live.last_poll.map(|(at, _)| unix_to_iso(at)),
        last_poll_status: live.last_poll.map(|(_, status)| status),
        waiting_for: live.waiting_for.as_deref(),
        paused_until: live.paused_until.map(unix_to_iso),
        lending: serde_json::json!({
            "lend_hours": live.computer.lend_hours,
            "clock": live.computer.clock,
            "hold": live.computer.hold,
            "resumes_at": live.computer.hold.as_ref().and_then(|h| h.resumes_at).map(unix_to_iso),
            "on_battery_percent": crate::lending::on_battery(live.computer.host),
            "battery_percent": crate::lending::battery(live.computer.host),
            "metered_network": live.computer.host.and_then(|h| h.metered),
            "clock_skew_secs": crate::host::clock_skew_secs(),
            "utc_offset_secs": crate::lending::offset_secs(live.computer.host, now_unix),
        }),
        memory: memory_json(&live.memory),
        cleanup: live.computer.cleanup.map_or(serde_json::Value::Null, |c| {
            serde_json::json!({
                "at": unix_to_iso(c.at),
                "images": c.images,
                "freed_bytes": c.freed_bytes,
                "unused_days": crate::launcher::UNUSED_DAYS,
            })
        }),
        callbacks: &live.computer.delivery,
        safety: &live.safety,
        mode: if live.managed_mode { "managed" } else { "jobs" },
        managed: live.managed.iter().map(crate::managed::view_json).collect(),
        limits: &live.limits,
        reach: crate::reach::view(),
        config_warning: live.config_warning.as_deref().map(one_line),
        version: env!("CARGO_PKG_VERSION"),
        pid: std::process::id(),
        started_at: unix_to_iso(*STARTED.get_or_init(self::now_unix)),
        updated_at: unix_to_iso(now_unix),
    };
    let mut bytes = serde_json::to_vec(&body).unwrap_or_else(|_| b"{}".to_vec());
    bytes.push(b'\n');
    bytes
}

/// A failure the Windows supervisor records when it cannot see the service.
pub fn failed_bytes(reason: &str) -> Vec<u8> {
    document(&empty_live(), now_unix(), false, Some(reason))
}

pub fn stopped_bytes() -> Vec<u8> {
    document(&empty_live(), now_unix(), true, None)
}

pub(super) fn empty_live() -> Live {
    Live {
        slots_used: None,
        slots_total: None,
        draining: false,
        paused_until: None,
        job_ids: Vec::new(),
        pulling: Vec::new(),
        memory: Default::default(),
        last_job_at: None,
        last_job_error: None,
        docker_error: None,
        last: None,
        poll_error: None,
        last_poll: None,
        waiting_for: None,
        limits: Limits::default(),
        config_warning: None,
        computer: Computer::default(),
        safety: crate::safety::Report::default(),
        managed_mode: false,
        managed: Vec::new(),
    }
}

pub(super) static RESTART: tokio::sync::Notify = tokio::sync::Notify::const_new();
pub(super) static WANT_RESTART: std::sync::atomic::AtomicBool =
    std::sync::atomic::AtomicBool::new(false);
