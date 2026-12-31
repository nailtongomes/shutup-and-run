mod checks;
mod ending;
mod images;
mod machine;
mod starting;
mod worker;
use crate::allowlist::{image_allowed, validate_image_name};
use crate::callback::validate_callback_url;
use crate::clock::{Clock, SystemClock};
use crate::config::{PullPolicy, Settings};
use crate::runtime::{Inspected, Runtime, RuntimeError, StartSpec};
use crate::store::{JobRecord, NewJob, Store, StoreError};
use crate::{
    REASON_EXITED, REASON_INTERRUPTED, REASON_LAUNCHER, REASON_START_FAILED, REASON_TIMEOUT,
};
use serde_json::{json, Value};
use std::collections::{HashMap, HashSet};
use std::sync::atomic::{AtomicU64, Ordering};
use std::sync::Arc;
use tokio::sync::Mutex;

use checks::*;
pub use checks::{check_request, Checked};
pub(crate) use checks::{image_runs, validate_command, validate_env, validate_job_key};

#[derive(Clone)]
pub struct LaunchRequest {
    pub image: String,
    pub env: HashMap<String, String>,
    pub timeout_secs: Option<u64>,
    pub cpu: Option<f64>,
    pub memory_bytes: Option<i64>,
    pub shm_bytes: Option<i64>,
    pub command: Option<Vec<String>>,
    pub job_key: Option<String>,
    pub callback_url: Option<String>,
    /// The caller's name for whose work this is (a person, an account):
    /// at most `max_jobs_per_key` jobs that have not ended share one.
    pub concurrency_key: Option<String>,
    /// 1.1.0: give it its robot's folder of files (`src/robotfiles.rs`).
    pub files: bool,
}

/// The names of `env`, never its values, like `StartSpec`.
impl std::fmt::Debug for LaunchRequest {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let mut names: Vec<&str> = self.env.keys().map(String::as_str).collect();
        names.sort_unstable();
        f.debug_struct("LaunchRequest")
            .field("image", &self.image)
            .field("env", &names)
            .field("timeout_secs", &self.timeout_secs)
            .field("cpu", &self.cpu)
            .field("memory_bytes", &self.memory_bytes)
            .field("shm_bytes", &self.shm_bytes)
            .field("command", &self.command)
            .field("job_key", &self.job_key)
            .field("callback_url", &self.callback_url)
            .field("concurrency_key", &self.concurrency_key)
            .field("files", &self.files)
            .finish()
    }
}

/// The env variable whose value names a job for people (0.2.67): the
/// running and ended lists, the monitor and a client's link show it.
pub const LABEL_ENV: &str = "COMPUTERNAME";
/// The most characters of a label that are kept.
pub const LABEL_MAX: usize = 64;

/// `COMPUTERNAME` of a request's env as a name for people: trimmed, only
/// letters, digits, spaces and `. _ - : # / ( ) @ +`, at most `LABEL_MAX`
/// characters. None when nothing is left.
pub fn job_label(env: &HashMap<String, String>) -> Option<String> {
    let value = env.get(LABEL_ENV)?;
    let kept: String = value
        .trim()
        .chars()
        .filter(|c| c.is_alphanumeric() || " ._-:#/()@+".contains(*c))
        .take(LABEL_MAX)
        .collect();
    let kept = kept.trim().to_string();
    (!kept.is_empty()).then_some(kept)
}

/// What `Launcher::hold_for_upgrade` found (0.2.68).
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum UpgradeHold {
    /// Held: no job starts until the update ends or its time passes.
    Held,
    /// Jobs running, starting or being prepared: nothing held.
    Busy(usize),
    /// A remote update holds it already.
    Already,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Slots {
    pub total: usize,
    pub used: usize,
    /// What a push may take: the slots not used, less one per repeat that
    /// waits for one.
    pub free: usize,
    /// Repeats due to start again with no slot yet (`src/repeat.rs`).
    pub waiting: usize,
    pub draining: bool,
}

/// What a start is to a repeat (`src/repeat.rs`): its first run, which
/// writes the repeat with the job, or a later one.
#[derive(Debug, Clone, Copy)]
pub enum Repeating<'a> {
    New {
        id: &'a str,
        job_key: Option<&'a str>,
        request: &'a str,
        plan: &'a str,
    },
    Run(&'a str),
}

/// Where a task came from. Only a `Poll` task may skip the allowlist, and
/// only when `poll_any_image` is set. A push never does.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum JobSource {
    Push,
    Poll,
    /// A run of a managed container definition, started by the worker
    /// itself. Checked like a push: the allowlist always applies.
    Managed,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum LaunchOutcome {
    Created(JobRecord),
    Existing(JobRecord),
}

#[derive(Debug, thiserror::Error)]
pub enum LaunchError {
    #[error("{0}")]
    BadRequest(String),
    #[error("image is not allowlisted")]
    Forbidden,
    #[error("no free slots")]
    NoSlots {
        total: usize,
        used: usize,
        /// Repeats owed the next free slots before any push.
        waiting: usize,
    },
    /// A server keeps at most `max_slots` repeats with a wait, and
    /// `repeat::MAX_SCHEDULED` with a schedule (0.3.1).
    #[error("{}", if *scheduled {
        format!("this server already has {limit} scheduled repeats: stop one first")
    } else {
        format!("this server already has {limit} repeats, one per slot: stop one first")
    })]
    RepeatsFull { limit: usize, scheduled: bool },
    #[error("draining")]
    Draining,
    /// The machine is short of memory or disk right now. Nothing was stored.
    #[error("{0}")]
    LowResources(crate::resources::Shortage),
    /// On a shared PC, the memory limits of the jobs that have not ended
    /// leave no room for this one's, however much is free right now. It
    /// clears when one of them ends. Nothing was stored.
    #[error("{0}")]
    Committed(Committed),
    /// `max_jobs_per_key` jobs with this `concurrency_key` have not ended.
    /// Nothing was stored.
    #[error("{0}")]
    KeyBusy(KeyBusy),
    /// A job with `files` that this server cannot give its folder now.
    /// Nothing was stored.
    #[error("{0}")]
    Files(crate::robotfiles::Refusal),
    /// `min_idle_secs` is set and the person at the PC is using it.
    #[error("{0}")]
    UserActive(UserActive),
    /// Outside `lend_hours`, a PC on a low battery, a person presenting, or a
    /// metered network.
    /// It clears by itself; nothing was stored.
    #[error("{0}")]
    NotLending(crate::lending::Hold),
    /// A critical condition of the computer. No consent lifts it; it clears
    /// by itself. Nothing was stored.
    #[error("blocked to protect this computer: {}", codes_of(.0))]
    SafetyBlocked(Vec<crate::safety::Finding>),
    /// A risk for the owner of the computer that the owner has not agreed
    /// to. Only a person at the machine can; nothing was stored.
    #[error("the owner of this computer has to authorize: {}", codes_of(.0))]
    AuthorizationRequired(Vec<crate::safety::Finding>),
    /// The machine runs managed containers and takes no job from outside.
    #[error("managed mode: this machine runs its own managed containers and takes no job")]
    ManagedMode,
    /// A managed container was asked to start while the machine takes jobs.
    #[error("managed mode is off")]
    JobsMode,
    /// This managed container already has a run that has not ended.
    #[error("already running")]
    AlreadyRunning,
    /// `pull_policy = "never"` and the image is not on the machine. Nothing
    /// was stored; it clears once the image is prepared.
    #[error("image {0} is not on this machine: prepare it with POST /v1/images/pull")]
    ImageNotPresent(String),
    #[error("{0}")]
    Unavailable(String),
}

fn codes_of(findings: &[crate::safety::Finding]) -> String {
    findings
        .iter()
        .map(|f| f.code.as_str())
        .collect::<Vec<_>>()
        .join(", ")
}

/// An image no job used for this many days is removed. A constant, like
/// the 7 days of job logs: the PC is the client's, and the worker does not
/// leave its leftovers on it.
pub const UNUSED_DAYS: i64 = 30;
/// How often that is looked at.
pub const CLEANUP_EVERY_SECS: i64 = 86_400;
/// The same, on a server whose disk is near its minimum (1.0.0).
pub const UNUSED_DAYS_LOW_DISK: i64 = 7;
/// On a server, an image with no tag and no container goes after it was
/// seen so for this many days: a tag pulled again leaves the old one.
pub const UNTAGGED_DAYS: i64 = 7;
/// Inside a `cleanup_hours` window that never closes, once in this long.
pub const CLEANUP_ROUND_SECS: i64 = 12 * 3600;
/// After a pass that failed, and between two for a disk that stays near its
/// minimum, the next waits this long.
pub const CLEANUP_AGAIN_SECS: i64 = 6 * 3600;
/// How often a server looks at the size of the other containers' logs.
pub const CUT_LOOK_SECS: u64 = 600;
/// How often a server looks whether its cleanup is due.
pub const CLEANUP_LOOK_SECS: u64 = 300;
/// Under `pull_policy = "never"`, an image Docker said was here is taken
/// as here for this long without asking again: a burst asks once. A
/// cleanup that removes images forgets them at once.
pub const IMAGE_SEEN_SECS: u64 = 30;

/// The most a job's image pull may take. A constant, apart from the job's
/// `timeout_secs`, which counts from the container's start.
pub const PULL_LIMIT_SECS: u64 = 1800;

/// How often a running job's counters are read (CPU throttling, CPU time,
/// memory): once per job every this long, one small Docker call, kept in
/// memory until the job ends.
pub const THROTTLE_SAMPLE_SECS: u64 = 30;
/// Seconds a new job runs before its first reading, then between the next
/// ones: at 3, 9 and 18 seconds of its life.
const EARLY_SAMPLES: [u64; 3] = [3, 6, 9];

/// A running job's readings so far: the last throttling counters, the CPU
/// time at the last reading, and the most memory any reading saw.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Sampled {
    pub throttling: Option<crate::runtime::Throttling>,
    pub cpu_ns: Option<u64>,
    pub memory_peak: Option<u64>,
    pub network_bytes: Option<u64>,
    /// `cpu_ns` at the last reading of every job (`sample_throttling`): the
    /// early ones of a new job (`EARLY_SAMPLES`) come between those.
    ticked_ns: Option<u64>,
}

impl Sampled {
    fn add(&mut self, read: crate::runtime::Stats) {
        self.throttling = read.throttling.or(self.throttling);
        self.cpu_ns = self.cpu_ns.max(read.cpu_ns);
        self.memory_peak = self.memory_peak.max(read.memory_bytes);
        self.network_bytes = self.network_bytes.max(read.network_bytes);
    }
}

/// The memory limits of the jobs that have not ended, what a shared PC lets
/// them commit together (`memory_total - min_free_memory`, the room the
/// machine keeps for its owner taken off), and what one more job asks.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Committed {
    pub committed_bytes: u64,
    pub quota_bytes: u64,
    pub needed_bytes: u64,
}

impl std::fmt::Display for Committed {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use crate::resources::human;
        write!(
            f,
            "memory committed to jobs: {} of {}, {} more asked",
            human(self.committed_bytes),
            human(self.quota_bytes),
            human(self.needed_bytes)
        )
    }
}

/// Why a job with a `concurrency_key` is refused. It can start later.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct KeyBusy {
    pub concurrency_key: String,
    pub running: u64,
    pub limit: usize,
}

impl std::fmt::Display for KeyBusy {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "{} jobs with concurrency_key {} have not ended; the limit is {}",
            self.running, self.concurrency_key, self.limit
        )
    }
}

/// How long a started container still counts as starting, for
/// `max_starting`: a browser's first seconds are the heaviest. Less for a
/// job that ends sooner. A constant.
pub const STARTING_SECS: u64 = 20;

/// The machine's own counters since the process started, for `/metrics`:
/// refusals by reason, and how long pulls and starts took.
#[derive(Debug, Default)]
struct Counters {
    refusals: std::collections::BTreeMap<&'static str, u64>,
    pull_secs: f64,
    pulls: u64,
    pulls_skipped: u64,
    start_secs: f64,
    starts: u64,
    /// When each image was last prepared (`POST /v1/images/pull`) to the end.
    prepared: std::collections::BTreeMap<String, i64>,
    /// Preparations that failed or ran out of time.
    prepare_failures: u64,
}

/// Why a job waits under `min_idle_secs`. It can start later, unchanged.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct UserActive {
    pub idle_secs: u64,
    pub needed_secs: u64,
}

impl std::fmt::Display for UserActive {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "the PC is in use: idle for {}s, {}s needed",
            self.idle_secs, self.needed_secs
        )
    }
}

/// A callback not answered is tried again once a minute for this long after
/// its job ended, then given up as `failed`.
pub const CALLBACK_RETRY_SECS: i64 = 3600;
/// The first tries are still running this soon after a job ended.
const CALLBACK_SETTLE_SECS: i64 = 30;

/// The most finished jobs the history keeps, whatever `history_days` is.
pub const MAX_HISTORY_ROWS: usize = 500;
/// The same on a server (`resource_profile = "server"`): a month of a
/// thousand jobs a day, and room to spare.
pub const SERVER_HISTORY_ROWS: usize = 50_000;

pub struct Launcher {
    worker: worker::Worker,
    /// What the robots' folders take, as measured last (1.1.0).
    pub(crate) files: Arc<crate::robotfiles::Book>,
    /// The micro apps of a Linux server (1.5.0).
    pub(crate) apps: crate::apps::Apps,
    settings: Settings,
    /// `effective()`.
    effective: std::sync::RwLock<Arc<Settings>>,
    /// `tasks_seen()`: when it was read, and what.
    tasks: std::sync::Mutex<Option<(i64, Arc<Vec<crate::capacity::Task>>)>>,
    runtime: Arc<dyn Runtime>,
    clock: Arc<dyn Clock>,
    store: Arc<Store>,
    /// shortcut: one process mutex around list+create. The count itself is the
    /// Docker list, so a restart does not forget running jobs. Two shutup-and-run
    /// processes on the same daemon can still exceed max_slots. Upgrade to a
    /// shared lock if you ever run more than one process.
    slots: Mutex<()>,
    /// Ids the reaper has decided to SIGKILL. The die event and the reaper
    /// share this so the stored reason is timeout_kill rather than exited.
    timeouts: Mutex<HashSet<String>>,
    /// Ids a person asked to stop, so the stored reason is launcher_kill.
    stops: Mutex<HashSet<String>>,
    /// One pass over the managed containers at a time.
    pub(crate) managed_pass: Mutex<()>,
    /// Told when a person changed something about a managed container.
    pub(crate) managed_changed: tokio::sync::Notify,
    /// When a push was last refused for lack of a slot (0.2.63): while it
    /// is less than `repeat::DEMAND_SECS` ago, an idle repeat with `yield`
    /// gives its turn. Memory only: a restart forgets it.
    demand_at: std::sync::atomic::AtomicI64,
    /// When this process started (0.3.1): a scheduled repeat's start
    /// before it, missed while the server was not running, is made up only
    /// within `repeat::MISSED_SECS`.
    started_at: std::sync::atomic::AtomicI64,
    /// Until when a remote update holds admission (0.2.68,
    /// `upgrade::remote`): no job starts while it runs. Memory only: the
    /// update ends this process, and one that fails or finds nothing to do
    /// gives it back.
    upgrading_until: std::sync::atomic::AtomicI64,
    /// When the last remote update ended without ending this process (it
    /// failed, or changed nothing): 0 for none. Memory only.
    upgrade_failed_at: std::sync::atomic::AtomicI64,
    /// Why, in the install script's own last lines (0.3.15).
    upgrade_failed_why: std::sync::Mutex<Option<String>>,
    /// How the desktop of a Windows server last answered (0.3.13).
    pub(crate) desktop: crate::desktop::Health,
    /// What this service takes from the machine (0.4.2).
    pub(crate) usage: crate::usage::Meter,
    /// Jobs answered with 202 whose image is still being pulled. They hold a
    /// slot. This set is memory only: after a restart such a row has no
    /// container and reconcile closes it.
    starting: Mutex<HashSet<String>>,
    /// Why the last poll failed, for status.json and the doctor. None after
    /// a poll that was answered.
    poll_error: std::sync::Mutex<Option<String>>,
    /// When the last request to the poll URL was sent and how it ended:
    /// `task`, `nothing`, `task_rejected`, `not_approved`, `error`.
    last_poll: std::sync::Mutex<Option<(i64, &'static str)>>,
    /// Told when a job that ran has ended, so the poller can ask for the
    /// next one without waiting for its interval.
    job_ended: tokio::sync::Notify,
    /// Where the owner's authorization and the incidents are kept: this
    /// machine's history. A demo runs on a throwaway history and still
    /// answers to the machine's own.
    safety_store: Arc<Store>,
    /// Critical conditions held until they recover (`safety::Latch`).
    latch: std::sync::Mutex<crate::safety::Latch>,
    /// The admission and the blocked codes last seen by the status loop,
    /// so a change is logged and recorded once.
    safety_seen: std::sync::Mutex<Option<(crate::safety::Admission, Vec<String>)>>,
    /// Readings given instead of the machine's own. Tests only.
    readings: std::sync::Mutex<Option<crate::safety::Readings>>,
    /// What the readings of each running job have said so far.
    samples: std::sync::Mutex<HashMap<String, Sampled>>,
    /// The hour of the week last written to `memory_hours`: slot, when, and
    /// the lowest written, so a reading only writes when it says more.
    memory_hour: std::sync::Mutex<Option<(u32, i64, u64)>>,
    /// Since when new jobs wait for memory, and up to when that wait is
    /// already counted in `memory_waits`.
    memory_wait: std::sync::Mutex<Option<(i64, i64)>>,
    /// One permit per job allowed to be starting (`max_starting`). None:
    /// no limit.
    starts: Option<Arc<tokio::sync::Semaphore>>,
    /// The permits held, by job.
    permits: std::sync::Mutex<HashMap<String, tokio::sync::OwnedSemaphorePermit>>,
    counters: std::sync::Mutex<Counters>,
    /// Images asked for with `POST /v1/images/pull` since the process
    /// started, by name: one pull each at a time.
    prepares: std::sync::Mutex<HashMap<String, Prepare>>,
    /// Images Docker said were here, and when it said so
    /// (`IMAGE_SEEN_SECS`). Held while Docker is asked, so the pushes of a
    /// burst wait for the first answer instead of each asking.
    seen_images: tokio::sync::Mutex<HashMap<String, std::time::Instant>>,
}

/// An image being prepared for jobs to come, or the last try.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct Prepare {
    pub image: String,
    /// `pulling`, `ready` or `failed`. A name never asked for is `ready` or
    /// `absent`, from the machine.
    pub state: &'static str,
    pub started_at: Option<i64>,
    pub ended_at: Option<i64>,
    pub pull_done_bytes: Option<u64>,
    pub pull_total_bytes: Option<u64>,
    pub error: Option<String>,
}

/// What a server's cleanup removed.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct Cleaned {
    pub at: i64,
    /// Stopped containers of this worker whose job had ended.
    pub containers: u64,
    /// Images no job used, or that was prepared, for `UNUSED_DAYS`.
    pub images: u64,
    /// Old copies of images, with no tag and no container for
    /// `UNTAGGED_DAYS` (1.0.0).
    pub untagged: u64,
    pub errors: u64,
    pub protected_images: u64,
    pub duration_ms: u64,
    pub status: &'static str,
    pub trigger: &'static str,
    /// Standalone volume prunes are disabled on servers.
    pub volumes: u64,
    /// Job log files older than 7 days.
    pub logs: u64,
    /// Files of the robots nothing touched for `robot_files_days` (1.1.0).
    pub robot_files: u64,
    /// Observed increase in free disk space, including concurrent writes.
    pub freed_bytes: u64,
    /// The user's temporary folders, on a Windows server (0.3.14): they go
    /// on after the answer, so it says `running` here.
    #[serde(skip_serializing_if = "Option::is_none")]
    pub temp: Option<crate::temp::Swept>,
}

impl Launcher {
    pub fn new(settings: Settings, runtime: Arc<dyn Runtime>) -> Result<Arc<Self>, StoreError> {
        Self::with_clock(settings, runtime, Arc::new(SystemClock))
    }

    pub fn with_clock(
        settings: Settings,
        runtime: Arc<dyn Runtime>,
        clock: Arc<dyn Clock>,
    ) -> Result<Arc<Self>, StoreError> {
        Self::build(settings, runtime, clock, None)
    }

    /// A launcher on a history of its own (a demo) that reads the owner's
    /// authorization and writes incidents in `machine`, the real history.
    pub fn for_demo(
        settings: Settings,
        runtime: Arc<dyn Runtime>,
        machine: Option<Arc<Store>>,
    ) -> Result<Arc<Self>, StoreError> {
        Self::build(settings, runtime, Arc::new(SystemClock), machine)
    }

    fn build(
        settings: Settings,
        runtime: Arc<dyn Runtime>,
        clock: Arc<dyn Clock>,
        machine: Option<Arc<Store>>,
    ) -> Result<Arc<Self>, StoreError> {
        let store = Arc::new(Store::open(&settings.history_path)?);
        if settings.server {
            store.settle_capacity(
                settings.remote_max_slots,
                &crate::capacity::Base::of(&settings),
            )?;
        }
        let started_at = clock.now_unix() as i64;
        let launcher = Self {
            worker: worker::Worker::load(&store, settings.server, started_at),
            files: Arc::default(),
            apps: crate::apps::Apps::load(&store, settings.server && !settings.scripts),
            safety_store: machine.unwrap_or_else(|| store.clone()),
            latch: std::sync::Mutex::new(crate::safety::Latch::new()),
            safety_seen: std::sync::Mutex::new(None),
            // A test must not depend on how busy the machine running it is.
            readings: std::sync::Mutex::new(cfg!(test).then(crate::safety::Readings::healthy)),
            samples: std::sync::Mutex::new(HashMap::new()),
            memory_hour: std::sync::Mutex::new(None),
            memory_wait: std::sync::Mutex::new(None),
            starts: settings
                .max_starting
                .map(|n| Arc::new(tokio::sync::Semaphore::new(n))),
            permits: std::sync::Mutex::new(HashMap::new()),
            counters: std::sync::Mutex::new(Counters::default()),
            prepares: std::sync::Mutex::new(HashMap::new()),
            seen_images: tokio::sync::Mutex::new(HashMap::new()),
            effective: std::sync::RwLock::new(Arc::new(settings.clone())),
            tasks: std::sync::Mutex::new(None),
            settings,
            runtime,
            clock,
            store,
            slots: Mutex::new(()),
            timeouts: Mutex::new(HashSet::new()),
            stops: Mutex::new(HashSet::new()),
            managed_pass: Mutex::new(()),
            managed_changed: tokio::sync::Notify::new(),
            demand_at: std::sync::atomic::AtomicI64::new(i64::MIN / 2),
            started_at: std::sync::atomic::AtomicI64::new(started_at),
            upgrading_until: std::sync::atomic::AtomicI64::new(0),
            upgrade_failed_at: std::sync::atomic::AtomicI64::new(0),
            upgrade_failed_why: std::sync::Mutex::new(None),
            desktop: Default::default(),
            usage: Default::default(),
            starting: Mutex::new(HashSet::new()),
            poll_error: std::sync::Mutex::new(None),
            last_poll: std::sync::Mutex::new(None),
            job_ended: tokio::sync::Notify::new(),
        };
        launcher.apply_capacity()?;
        // A machine with less memory than when the panel set it.
        let now = launcher.effective();
        let set = launcher.store.capacity_state()?;
        if let (Some(job), Some(total)) = (now.max_job_memory, launcher.machine_memory()) {
            let panel = set.job_memory.is_some() || set.free_memory.is_some();
            if panel && job.saturating_add(now.min_free_memory) > total {
                tracing::warn!("the memory set from the panel does not fit this machine any more: the config's is used");
                launcher.store.forget_capacity_memory()?;
                launcher.apply_capacity()?;
            }
        }
        Ok(Arc::new(launcher))
    }

    /// The settings in force: the config, and on a server what the panel set
    /// on top (`max_slots`, `max_job_memory`, `min_free_memory`; since 1.3.0
    /// `robot_files`, since 1.4.0 `allowlist`, `remote_restart` and
    /// `desktop_view`). Whatever decides on one of them reads it here, never in
    /// `settings`.
    pub fn effective(&self) -> Arc<Settings> {
        self.effective.read().expect("effective").clone()
    }

    pub(crate) fn apply_capacity(&self) -> Result<(), StoreError> {
        if self.settings.server {
            let mut settings = self.settings.clone();
            crate::capacity::overlay(&mut settings, &self.store.capacity_state()?);
            crate::robotfiles::overlay(&mut settings, &self.store);
            crate::permits::overlay(&mut settings, &self.store);
            *self.effective.write().expect("effective") = Arc::new(settings);
        }
        Ok(())
    }

    /// The slots a job may take: all of them less one for each micro app that
    /// is on (1.5.0).
    pub fn job_slots(&self) -> usize {
        self.effective().max_slots.saturating_sub(self.apps.on())
    }

    /// The machine's memory. None when it does not say.
    pub(crate) fn machine_memory(&self) -> Option<u64> {
        self.read_machine().inner.memory_total
    }

    /// The tasks of the last week, for `/health` read at most once a minute.
    /// A person who opens the capacity gets them `fresh`.
    pub(crate) fn tasks_seen(&self, fresh: bool) -> Arc<Vec<crate::capacity::Task>> {
        let now = self.now();
        let mut kept = self.tasks.lock().expect("tasks");
        if let Some((at, tasks)) = &*kept {
            if !fresh && (0..60).contains(&(now - at)) {
                return tasks.clone();
            }
        }
        let mut tasks = self
            .store
            .tasks(now - crate::capacity::TASK_SECS)
            .unwrap_or_default();
        tasks.truncate(crate::capacity::MAX_TASKS);
        for task in &mut tasks {
            task.whole = self.settings.scripts;
        }
        let tasks = Arc::new(tasks);
        *kept = Some((now, tasks.clone()));
        tasks
    }

    /// What to keep for a job: its limit, or on a Linux server less when its
    /// request named none and its task is known (0.4.9). A script of a
    /// Windows server says nothing when it runs out, so it keeps its limit.
    fn reserve_for(
        &self,
        limit: Option<i64>,
        named: bool,
        image: &str,
        repeat: Option<&str>,
        label: Option<&str>,
    ) -> Result<Option<i64>, LaunchError> {
        let (true, false, false, Some(limit)) =
            (self.settings.server, self.settings.scripts, named, limit)
        else {
            return Ok(limit);
        };
        let since = self.now() - crate::capacity::TASK_SECS;
        let used = self
            .store
            .task_use(image, repeat, label, since)
            .map_err(store_err)?;
        Ok(Some(used.wanted().map_or(limit, |wanted| {
            limit.min(wanted.min(i64::MAX as u64) as i64)
        })))
    }

    pub fn runtime(&self) -> &Arc<dyn Runtime> {
        &self.runtime
    }

    pub fn settings(&self) -> &Settings {
        &self.settings
    }

    pub(crate) fn store(&self) -> &Arc<Store> {
        &self.store
    }

    pub(crate) fn now(&self) -> i64 {
        self.clock.now_unix() as i64
    }

    /// When this process started.
    pub(crate) fn started_at(&self) -> i64 {
        self.started_at.load(std::sync::atomic::Ordering::Relaxed)
    }

    /// A test's restart of this process at `at`.
    #[cfg(test)]
    pub(crate) fn set_started_at(&self, at: i64) {
        self.started_at
            .store(at, std::sync::atomic::Ordering::Relaxed);
    }

    /// Whether pushes were refused for lack of a slot in the last
    /// `repeat::DEMAND_SECS`: idle repeats with `yield` give their turn.
    pub(crate) fn demand(&self) -> bool {
        let at = self.demand_at.load(std::sync::atomic::Ordering::Relaxed);
        self.now().saturating_sub(at) < crate::repeat::DEMAND_SECS
    }

    /// True while the machine runs managed containers and takes no job.
    /// Read from the history every time: the CLI changes it there.
    pub fn managed_mode(&self) -> Result<bool, LaunchError> {
        self.store.managed_mode().map_err(store_err)
    }

    /// Changes the mode, only while nothing runs or is starting. Under the
    /// slot lock, so no admission is half way through. `Ok(false)`: busy.
    pub async fn set_managed_mode(&self, managed: bool) -> Result<bool, LaunchError> {
        let _guard = self.slots.lock().await;
        let changed = self.store.set_managed_mode(managed).map_err(store_err)?;
        if changed {
            tracing::info!(managed, "mode");
            self.managed_changed.notify_one();
        }
        Ok(changed)
    }

    pub fn token_matches(&self, provided: &str) -> bool {
        self.settings.token.matches(provided)
    }

    pub fn ban_until(&self, ip: &str) -> Result<Option<i64>, LaunchError> {
        self.store
            .active_ban(ip, self.clock.now_unix() as i64)
            .map_err(store_err)
    }

    pub fn note_auth_failure(&self, ip: &str) -> Result<crate::store::Strike, LaunchError> {
        self.store
            .record_failure(
                ip,
                self.clock.now_unix() as i64,
                self.settings.auth_failures,
                self.settings.ban_secs as i64,
            )
            .map_err(store_err)
    }

    pub fn clear_auth_failures(&self, ip: &str) -> Result<(), LaunchError> {
        self.store.clear_failures(ip).map_err(store_err)
    }

    pub fn list_bans(&self) -> Result<Vec<crate::store::Ban>, LaunchError> {
        self.store
            .list_bans(self.clock.now_unix() as i64)
            .map_err(store_err)
    }

    pub fn lift_ban(&self, ip: &str) -> Result<bool, LaunchError> {
        self.store.lift_ban(ip).map_err(store_err)
    }

    pub fn draining(&self) -> Result<bool, LaunchError> {
        if self.upgrading() {
            return Ok(true);
        }
        self.store
            .draining_at(self.clock.now_unix() as i64)
            .map_err(store_err)
    }

    /// A remote update holds admission now (0.2.68): taken as a pause.
    pub fn upgrading(&self) -> bool {
        self.now()
            < self
                .upgrading_until
                .load(std::sync::atomic::Ordering::Relaxed)
    }

    /// Holds admission for a remote update, on an idle machine only: the
    /// number of jobs running, starting or being prepared otherwise, with
    /// nothing held. In the slot lock, so no job starts between the look
    /// and the hold.
    pub async fn hold_for_upgrade(&self, secs: i64) -> Result<UpgradeHold, LaunchError> {
        let _guard = self.slots.lock().await;
        if self.upgrading() {
            return Ok(UpgradeHold::Already);
        }
        let busy = self.used_slots().await? + self.preparing() + self.apps.changing();
        if busy > 0 {
            return Ok(UpgradeHold::Busy(busy));
        }
        self.upgrading_until
            .store(self.now() + secs, std::sync::atomic::Ordering::Relaxed);
        tracing::info!(secs, "remote update: no job starts until it ends");
        Ok(UpgradeHold::Held)
    }

    /// Runs `change` on a script of the machine's own folder, only while no
    /// job of it runs or starts: `None` otherwise. In the slot lock, so none
    /// starts in the middle. Windows does not tell `A.py` from `a.py`.
    pub async fn while_script_rests<T: Send + 'static>(
        &self,
        image: &str,
        change: impl FnOnce() -> T + Send + 'static,
    ) -> Result<Option<T>, LaunchError> {
        let _guard = self.slots.lock().await;
        let image = image.to_lowercase();
        let running = self.store.running_images().map_err(store_err)?;
        if running.iter().any(|other| other.to_lowercase() == image) {
            return Ok(None);
        }
        tokio::task::spawn_blocking(change)
            .await
            .map(Some)
            .map_err(|err| LaunchError::Unavailable(err.to_string()))
    }

    /// Held, no job is admitted.
    pub(crate) async fn slots_guard(&self) -> tokio::sync::MutexGuard<'_, ()> {
        self.slots.lock().await
    }

    /// What the hold was for did not begin: jobs start again now.
    pub fn release_hold(&self) {
        self.upgrading_until
            .store(0, std::sync::atomic::Ordering::Relaxed);
    }

    /// The update ended without ending this process (it failed, or changed
    /// nothing): jobs start again, and `/health` says when and `why`.
    pub fn release_upgrade(&self, why: &str) {
        self.upgrading_until
            .store(0, std::sync::atomic::Ordering::Relaxed);
        let token = why
            .split_whitespace()
            .any(|w| self.settings.token.matches(w));
        *self.upgrade_failed_why.lock().expect("upgrade") =
            (!why.is_empty() && !token).then(|| why.to_string());
        self.upgrade_failed_at
            .store(self.now(), std::sync::atomic::Ordering::Relaxed);
    }

    /// Why the last remote update failed, when its script said.
    pub fn upgrade_failed_why(&self) -> Option<String> {
        self.upgrade_failed_why.lock().expect("upgrade").clone()
    }

    /// When the last remote update ended without ending this process.
    pub fn upgrade_failed_at(&self) -> Option<i64> {
        let at = self
            .upgrade_failed_at
            .load(std::sync::atomic::Ordering::Relaxed);
        (at > 0).then_some(at)
    }

    pub fn set_draining(&self, draining: bool) -> Result<bool, LaunchError> {
        self.store.set_draining(draining).map_err(store_err)?;
        tracing::info!(draining, "drain mode");
        Ok(draining)
    }

    /// A pause that ends by itself after `secs`. Returns when.
    pub fn pause_for(&self, secs: u64) -> Result<i64, LaunchError> {
        let until = self.clock.now_unix() as i64 + secs as i64;
        self.store.pause_until(until).map_err(store_err)?;
        tracing::info!(until, "paused for a while");
        Ok(until)
    }

    /// When the pause ends by itself. None for no pause, or one until
    /// someone resumes.
    pub fn paused_until(&self) -> Option<i64> {
        self.store
            .paused_until(self.clock.now_unix() as i64)
            .ok()
            .flatten()
    }

    /// When the pause there is now began (0.4.8).
    pub fn paused_since(&self) -> Option<i64> {
        self.store.paused_since(self.now()).ok().flatten()
    }

    pub(crate) async fn change_capacity(
        &self,
        edit: &crate::capacity::Edit,
    ) -> Result<Option<crate::capacity::Change>, crate::capacity::Refused> {
        use crate::capacity::{Base, Refused, Values, LEAST_FREE, LEAST_JOB};
        let _guard = self.slots.lock().await;
        if self.upgrading() {
            return Err(Refused::Upgrading);
        }
        let Some(ceiling) = self.settings.remote_max_slots else {
            return Err(Refused::Disabled);
        };
        if edit.max_slots > ceiling {
            return Err(Refused::Ceiling);
        }
        // The slots of its micro apps, and one for the jobs.
        let apps = self.apps.on();
        if apps > 0 && edit.max_slots <= apps {
            return Err(Refused::Apps);
        }
        let now = Values::of(&self.effective());
        // Only what changes is checked: a value the config set below the
        // least, sent as it is, stays.
        let job = edit
            .max_job_memory_bytes
            .filter(|&v| Some(v) != now.job_memory);
        let free = edit.min_free_memory_bytes.filter(|&v| v != now.free_memory);
        if job.is_some() || free.is_some() {
            let together = job
                .or(now.job_memory)
                .unwrap_or(0)
                .saturating_add(free.unwrap_or(now.free_memory));
            if job.is_some_and(|v| v < LEAST_JOB)
                || free.is_some_and(|v| v < LEAST_FREE)
                || self.machine_memory().is_none_or(|total| together > total)
            {
                return Err(Refused::Memory);
            }
        }
        if let Some(job) = job.filter(|&v| now.job_memory.is_none_or(|old| v < old)) {
            let repeats = self.store.repeats().map_err(|_| Refused::Unavailable)?;
            let named = |row: &crate::store::RepeatRow| {
                let request = serde_json::from_str::<Value>(&row.request).ok()?;
                match &request["memory"] {
                    Value::String(text) => crate::bytesize::parse_qty(text).ok(),
                    value => value.as_i64(),
                }
            };
            if repeats
                .iter()
                .filter_map(named)
                .any(|bytes| bytes as u64 > job)
            {
                return Err(Refused::Repeat);
            }
        }
        let change = self
            .store
            .change_capacity(edit, &now, &Base::of(&self.settings), self.now())
            .map_err(|_| Refused::Unavailable)?;
        self.apply_capacity().map_err(|_| Refused::Unavailable)?;
        self.managed_changed.notify_one();
        Ok(change)
    }

    pub async fn slots(&self) -> Result<Slots, LaunchError> {
        let used = self.used_slots().await?;
        let total = self.job_slots();
        let draining = self.draining()?;
        let waiting = self.repeats_waiting()?;
        Ok(Slots {
            total,
            used,
            free: total.saturating_sub(used + waiting),
            waiting,
            draining,
        })
    }

    pub fn delivery(&self) -> crate::store::Delivery {
        self.store.delivery().unwrap_or_default()
    }

    /// An edited repeat's request (0.3.8, `PATCH /v1/repeats/{id}`) is
    /// checked as a push's is before it is kept: the allowlist, the limits,
    /// and under `pull_policy = "never"` its image there. Nothing starts.
    pub async fn check_repeat_request(&self, req: LaunchRequest) -> Result<(), LaunchError> {
        let Checked { spec, .. } = check_request(req, &self.effective(), JobSource::Push)?;
        if self.must_be_here(&spec.image) && !self.image_here(&spec.image).await {
            return Err(LaunchError::ImageNotPresent(spec.image));
        }
        Ok(())
    }

    /// Resolves when a job that ran has ended since the last call.
    pub async fn job_ended(&self) {
        self.job_ended.notified().await
    }

    /// Records a request to the poll URL: now, and how it ended.
    pub fn note_poll(&self, status: &'static str) {
        *self.last_poll.lock().expect("last poll") = Some((self.clock.now_unix() as i64, status));
    }

    pub fn set_poll_error(&self, error: Option<String>) {
        *self.poll_error.lock().expect("poll error") = error;
    }

    pub fn last_job(&self) -> Result<Option<JobRecord>, LaunchError> {
        self.store.last_job().map_err(store_err)
    }

    /// One read for the status page and for `status.json`. Docker down is
    /// `failed`; the page and the file cannot disagree about that.
    pub async fn live_status(&self) -> crate::status::Live {
        let (slots, docker_error) = match self.slots().await {
            Ok(slots) => (Some(slots), None),
            Err(err) => (None, Some(err.to_string())),
        };
        let mut job_ids = self.store.running_ids().unwrap_or_default();
        job_ids.sort();
        let pulling = self.store.pulling().unwrap_or_default();
        let last = self.last_job().ok().flatten();
        let machine = self.read_machine();
        let mut safety = self.safety_with(&machine);
        self.note_safety(&safety);
        safety.incidents = self.safety_store.incidents(5).unwrap_or_default();
        let last_job_error = match (&docker_error, &last) {
            (None, Some(job)) => crate::status::job_error(job),
            _ => None,
        };
        let (managed_mode, managed) =
            crate::managed::views(&self.store, self.now()).unwrap_or_default();
        let memory = self.memory_view(
            &safety,
            &machine,
            slots.is_some_and(|s| s.free > 0 && !s.draining),
        );
        crate::status::Live {
            slots_used: slots.map(|s| s.used as u64),
            slots_total: slots.map(|s| s.total as u64),
            draining: slots.is_some_and(|s| s.draining),
            paused_until: self.paused_until(),
            job_ids,
            pulling,
            last_job_at: last
                .as_ref()
                .map(|job| job.ended_at.unwrap_or(job.started_at)),
            last_job_error,
            docker_error,
            last,
            poll_error: self.poll_error.lock().expect("poll error").clone(),
            last_poll: *self.last_poll.lock().expect("last poll"),
            waiting_for: self.waiting_for_with(&safety, &machine),
            computer: crate::status::Computer::read(self, &machine),
            safety,
            limits: crate::status::Limits::of(&self.effective()),
            config_warning: self.settings.config_warning.clone(),
            managed_mode,
            managed,
            memory,
        }
    }

    /// What memory keeps from starting now, and what the history says about
    /// it. Records, as it goes, the owner's lowest memory in this hour of
    /// the week and the time new jobs waited for memory (`open`: a slot is
    /// free and the worker is not paused).
    fn memory_view(
        &self,
        safety: &crate::safety::Report,
        machine: &crate::safety::Readings,
        open: bool,
    ) -> crate::memory::View {
        use crate::memory::{self, View};
        let now = self.clock.now_unix() as i64;
        let offset = crate::lending::offset_secs(machine.host, now);
        let shortage = self.shortage_for(None, machine);
        let need = memory::need(safety, machine, shortage.as_ref());

        let owner = if machine.windows {
            machine
                .host
                .and_then(|h| h.memory_total.zip(h.memory_available))
        } else {
            machine
                .inner
                .memory_total
                .zip(machine.inner.memory_available)
        };
        if let Some((total, available)) = owner {
            let slot = memory::slot_of(now, offset);
            let mut last = self.memory_hour.lock().expect("memory hour");
            let write = match *last {
                Some((at_slot, at, lowest)) => {
                    at_slot != slot || available < lowest || now - at >= 600
                }
                None => true,
            };
            if write
                && self
                    .store
                    .note_memory_hour(slot, now, available, total)
                    .is_ok()
            {
                let lowest = match *last {
                    Some((at_slot, _, lowest)) if at_slot == slot => lowest.min(available),
                    _ => available,
                };
                *last = Some((slot, now, lowest));
            }
        }

        let day = |at: i64| (at + offset).div_euclid(86_400);
        let mut wait = self.memory_wait.lock().expect("memory wait");
        match (*wait, need.is_some() && open) {
            (None, true) => *wait = Some((now, now)),
            (Some((since, counted)), true) if now - counted >= 60 => {
                let _ = self
                    .store
                    .add_memory_wait(day(counted), (now - counted) as u64);
                *wait = Some((since, now));
            }
            (Some((_, counted)), false) => {
                if now > counted {
                    let _ = self
                        .store
                        .add_memory_wait(day(counted), (now - counted) as u64);
                }
                *wait = None;
            }
            _ => {}
        }
        let (today, week) = self.store.memory_waited(day(now)).unwrap_or_default();
        let ongoing = wait.map_or(0, |(_, counted)| (now - counted).max(0) as u64);
        let short_hours = self
            .store
            .memory_hours(now - memory::WEEK_SECS)
            .ok()
            .and_then(|hours| memory::short_hours(&hours, self.settings.lend_hours.as_ref()));
        View {
            need,
            waiting_since: wait.map(|(since, _)| since),
            waited_today_secs: today + ongoing,
            waited_week_secs: week + ongoing,
            short_hours,
        }
    }

    pub fn counts(&self) -> Result<crate::store::JobCounts, LaunchError> {
        self.store.counts().map_err(store_err)
    }

    fn count_refusal(&self, err: &LaunchError) {
        let reason = refusal_reason(err);
        if self.settings.server {
            self.worker.refusal(self.now(), reason);
        }
        *self
            .counters
            .lock()
            .expect("counters")
            .refusals
            .entry(reason)
            .or_default() += 1;
    }

    /// Every permit of `max_starting` is taken: a poll would only fetch a
    /// task that waits.
    pub fn starts_full(&self) -> bool {
        self.starts
            .as_ref()
            .is_some_and(|starts| starts.available_permits() == 0)
    }

    /// The jobs that have not ended, oldest first, each with whether it is
    /// still starting (waiting its turn, pulling, or not started yet).
    pub async fn unfinished(&self) -> Result<Vec<(crate::store::Unfinished, bool)>, LaunchError> {
        let rows = self.store.unfinished().map_err(store_err)?;
        let starting = self.starting.lock().await;
        Ok(rows
            .into_iter()
            .map(|row| {
                let is_starting = starting.contains(&row.job.id);
                (row, is_starting)
            })
            .collect())
    }

    /// When a running script last printed (a Windows server, 0.4.1).
    pub fn last_output_at(&self, id: &str) -> Option<i64> {
        self.runtime.last_output_at(id)
    }

    /// The jobs that ended last, newest first, at most `limit`.
    pub fn ended(
        &self,
        limit: usize,
        each: impl FnMut(&crate::store::Unfinished),
    ) -> Result<(), LaunchError> {
        self.store.ended(limit, each).map_err(store_err)
    }

    /// The lines `/metrics` adds to `metrics_text`: refusals by reason since
    /// the process started, pull and start times, jobs by state.
    pub async fn metrics_more(&self) -> Result<String, LaunchError> {
        use std::fmt::Write;
        let ended = self.store.ended_by_reason().map_err(store_err)?;
        let unfinished = self.store.running_ids().map_err(store_err)?.len();
        let starting = self.starting.lock().await.len().min(unfinished);
        let counters = self.counters.lock().expect("counters");
        let mut out = String::new();
        if self.settings.server {
            self.worker.metrics(&mut out);
        }
        let _ = writeln!(out, "# HELP shutup_and_run_jobs Jobs that have not ended, by state: starting (waiting its turn, pulling its image) or running.");
        let _ = writeln!(out, "# TYPE shutup_and_run_jobs gauge");
        let _ = writeln!(out, "shutup_and_run_jobs{{state=\"starting\"}} {starting}");
        let _ = writeln!(
            out,
            "shutup_and_run_jobs{{state=\"running\"}} {}",
            unfinished - starting
        );
        let _ = writeln!(
            out,
            "# HELP shutup_and_run_jobs_ended Jobs in the history that have ended, by reason."
        );
        let _ = writeln!(out, "# TYPE shutup_and_run_jobs_ended gauge");
        for (reason, n) in &ended {
            let _ = writeln!(out, "shutup_and_run_jobs_ended{{reason=\"{reason}\"}} {n}");
        }
        let _ = writeln!(out, "# HELP shutup_and_run_refusals_total Jobs refused since the process started, by reason. Nothing of them was stored.");
        let _ = writeln!(out, "# TYPE shutup_and_run_refusals_total counter");
        for (reason, n) in &counters.refusals {
            let _ = writeln!(
                out,
                "shutup_and_run_refusals_total{{reason=\"{reason}\"}} {n}"
            );
        }
        let _ = writeln!(out, "# HELP shutup_and_run_pull_seconds Image pulls since the process started and the seconds they took. A pull skipped under pull_policy missing is not one.");
        let _ = writeln!(out, "# TYPE shutup_and_run_pull_seconds summary");
        let _ = writeln!(
            out,
            "shutup_and_run_pull_seconds_sum {:.3}",
            counters.pull_secs
        );
        let _ = writeln!(out, "shutup_and_run_pull_seconds_count {}", counters.pulls);
        let _ = writeln!(out, "# HELP shutup_and_run_pulls_skipped_total Pulls not made: the image was here and pull_policy is missing.");
        let _ = writeln!(out, "# TYPE shutup_and_run_pulls_skipped_total counter");
        let _ = writeln!(
            out,
            "shutup_and_run_pulls_skipped_total {}",
            counters.pulls_skipped
        );
        let _ = writeln!(out, "# HELP shutup_and_run_start_seconds Containers started since the process started and the seconds from acceptance to start: the wait for max_starting, the pull, the create.");
        let _ = writeln!(out, "# TYPE shutup_and_run_start_seconds summary");
        let _ = writeln!(
            out,
            "shutup_and_run_start_seconds_sum {:.3}",
            counters.start_secs
        );
        let _ = writeln!(
            out,
            "shutup_and_run_start_seconds_count {}",
            counters.starts
        );
        let _ = writeln!(out, "# HELP shutup_and_run_image_prepared_timestamp_seconds When each image was last prepared with POST /v1/images/pull, since the process started.");
        let _ = writeln!(
            out,
            "# TYPE shutup_and_run_image_prepared_timestamp_seconds gauge"
        );
        for (image, at) in &counters.prepared {
            let _ = writeln!(
                out,
                "shutup_and_run_image_prepared_timestamp_seconds{{image=\"{image}\"}} {at}"
            );
        }
        let _ = writeln!(out, "# HELP shutup_and_run_image_prepare_failures_total Preparations that failed or ran out of time since the process started.");
        let _ = writeln!(
            out,
            "# TYPE shutup_and_run_image_prepare_failures_total counter"
        );
        let _ = writeln!(
            out,
            "shutup_and_run_image_prepare_failures_total {}",
            counters.prepare_failures
        );
        drop(counters);
        // Read now, like /health: a new job needs these above their minimum.
        let machine = self.read_machine().inner;
        let gauges = [
            (
                "memory_available_bytes",
                "Memory available on the machine now.",
                machine.memory_available,
            ),
            (
                "min_free_memory_bytes",
                "Memory a new job leaves free (min_free_memory).",
                Some(self.effective().min_free_memory),
            ),
            (
                "disk_free_bytes",
                "Disk free where the history is, now.",
                machine.disk_free,
            ),
            (
                "min_free_disk_bytes",
                "Disk a new job needs free (min_free_disk).",
                Some(self.settings.min_free_disk),
            ),
        ];
        for (name, help, value) in gauges {
            let Some(value) = value else { continue };
            let _ = writeln!(out, "# HELP shutup_and_run_{name} {help}");
            let _ = writeln!(out, "# TYPE shutup_and_run_{name} gauge");
            let _ = writeln!(out, "shutup_and_run_{name} {value}");
        }
        Ok(out)
    }

    /// Repeats owed a slot now. 0 on a history that cannot be read: the
    /// admission that follows reads it again and says so.
    fn repeats_waiting(&self) -> Result<usize, LaunchError> {
        self.store
            .repeats_waiting(self.now(), self.demand())
            .map_err(store_err)
    }

    /// Recent jobs, newest first, for the local page.
    pub fn recent_jobs(&self, limit: usize) -> Result<Vec<JobRecord>, LaunchError> {
        self.store.recent(limit).map_err(store_err)
    }

    /// What Docker and the kernel said about how a job used its limits,
    /// recorded once as it ends: killed for memory, or held at its CPU limit
    /// most of the time. For the owner; the job's exit code is not changed.
    fn note_resource_incidents(
        &self,
        job: &JobRecord,
        throttled: Option<crate::runtime::Throttling>,
    ) {
        let at = self.clock.now_unix() as i64;
        if let Some(read) = throttled.filter(|read| read.significant()) {
            let detail = format!(
                "job {} ({}) was held at its CPU limit in {}% of its time",
                job.id,
                job.image,
                read.throttled_periods * 100 / read.periods.max(1)
            );
            tracing::warn!(%detail, "cpu throttling");
            let _ = self.safety_store.add_incident(at, "cpu_throttled", &detail);
        }
        if job.oom_killed {
            let detail = format!(
                "job {} ({}) reached its memory limit and the kernel killed it",
                job.id, job.image
            );
            tracing::warn!(%detail, "out of memory");
            let _ = self.safety_store.add_incident(at, "oom", &detail);
        }
    }

    pub fn purge_once(&self) -> Result<usize, LaunchError> {
        let days = self.settings.history_days;
        let now = self.clock.now_unix() as i64;
        // history_days = 0 purges every finished row on the next pass.
        let cutoff = now.saturating_sub((days as i64).saturating_mul(86_400));
        let removed = if days == 0 {
            self.store
                .purge_finished_before(now.saturating_add(1))
                .map_err(store_err)?
        } else {
            self.store
                .purge_finished_before(cutoff)
                .map_err(store_err)?
        };
        let removed = removed
            + self
                .store
                .purge_beyond(self.settings.history_rows())
                .map_err(store_err)?;
        if removed > 0 {
            tracing::info!(removed, "purged old jobs");
        }
        let logs = if self.settings.server {
            let mut scan = Cleaned::default();
            self.scan_logs(&mut scan);
            scan.logs as usize
        } else {
            crate::joblogs::purge(&self.settings.history_path, std::time::SystemTime::now())
        };
        if logs > 0 {
            tracing::info!(logs, "deleted job logs older than 7 days");
        }
        Ok(removed)
    }

    pub async fn prune_once(&self) -> Result<(usize, usize), LaunchError> {
        if self.settings.server {
            return self.light_sweep().await.map(|n| (n, 0));
        }
        let stopped = self.runtime.list_stopped().await.map_err(unavailable)?;
        let mut containers = 0usize;
        for id in stopped {
            if self
                .store
                .get(&id)
                .map_err(store_err)?
                .is_some_and(|job| !job.is_finished())
            {
                self.complete(&id, None, true).await;
            }
            match self.runtime.remove(&id).await {
                Ok(()) => containers += 1,
                Err(err) => tracing::warn!(%id, error = %err, "prune could not remove container"),
            }
        }
        let mut images = 0usize;
        for image in self.store.images().map_err(store_err)? {
            match self.runtime.image_in_use(&image).await {
                Ok(true) => {}
                Ok(false) => match self.runtime.remove_image(&image).await {
                    Ok(()) => images += 1,
                    Err(err) => {
                        tracing::warn!(%image, error = %err, "prune could not remove image")
                    }
                },
                Err(err) => tracing::warn!(%image, error = %err, "prune image check failed"),
            }
        }
        if containers + images > 0 {
            tracing::info!(containers, images, "pruned");
        }
        Ok((containers, images))
    }
}

pub fn spawn_maintenance(launcher: Arc<Launcher>) {
    let reaper = launcher.settings.reaper_interval;
    let purge = launcher.settings.purge_interval;
    let prune = launcher.settings.prune_interval;
    // A loop of its own: a receiver that hangs must not delay the reaper.
    let callbacks = launcher.clone();
    crate::alive::keep("callbacks", move || {
        let callbacks = callbacks.clone();
        async move {
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(60)).await;
                if let Err(err) = callbacks.retry_callbacks().await {
                    tracing::warn!(error = %err, "callbacks");
                }
            }
        }
    });
    // Also apart: a Docker that is slow to answer about one job's CPU must
    // not hold the reaper either.
    let throttling = launcher.clone();
    crate::alive::keep("usage", move || {
        let throttling = throttling.clone();
        async move {
            if throttling.settings.server {
                throttling.usage.load(&throttling.store);
                throttling.usage.tick();
            }
            loop {
                tokio::time::sleep(std::time::Duration::from_secs(THROTTLE_SAMPLE_SECS)).await;
                if throttling.settings.server {
                    throttling.usage.tick();
                }
                throttling.sample_throttling().await;
            }
        }
    });
    if launcher.settings.server {
        let launcher = launcher.clone();
        crate::alive::keep("cleanup", move || tidy(launcher.clone()));
    }
    if launcher.apps.here() {
        let launcher = launcher.clone();
        crate::alive::keep("apps", move || crate::apps::watch(launcher.clone()));
    }
    crate::alive::keep("maintenance", move || {
        maintain(launcher.clone(), reaper, purge, prune)
    });
}

/// A server's cleanup and the cut of logs, apart from `maintain`: a pass
/// takes minutes, and jobs go on being timed meanwhile.
async fn tidy(launcher: Arc<Launcher>) {
    // Not at a start: right after an update there is time to say no.
    let mut cut = std::time::Duration::from_secs(CUT_LOOK_SECS);
    launcher.empty_trash().await;
    launcher.watch_files(true).await;
    loop {
        launcher.end_deleted().await;
        launcher.end_sent().await;
        if let Err(err) = launcher.cleanup_if_due().await {
            tracing::warn!(error = %err, "cleanup");
        }
        if cut.is_zero() {
            cut = std::time::Duration::from_secs(CUT_LOOK_SECS);
            if let Err(err) = launcher.cut_logs().await {
                tracing::warn!(error = %err, "container logs");
            }
            launcher.watch_files(false).await;
        }
        let wait = std::time::Duration::from_secs(CLEANUP_LOOK_SECS);
        tokio::time::sleep(wait).await;
        cut = cut.saturating_sub(wait);
    }
}

async fn maintain(
    launcher: Arc<Launcher>,
    reaper: std::time::Duration,
    purge: std::time::Duration,
    prune: std::time::Duration,
) {
    let mut ticks = tokio::time::interval(std::time::Duration::from_secs(1));
    ticks.set_missed_tick_behavior(tokio::time::MissedTickBehavior::Delay);
    let mut since_reap = std::time::Duration::ZERO;
    let mut since_purge = std::time::Duration::ZERO;
    let mut since_prune = std::time::Duration::ZERO;
    // Anywhere but on a server, whose cleanup is `tidy`'s: the first look
    // ten minutes after a start, then every hour; the pass once a day.
    let mut since_cleanup = std::time::Duration::from_secs(50 * 60);
    loop {
        ticks.tick().await;
        let step = std::time::Duration::from_secs(1);
        since_reap += step;
        since_purge += step;
        since_prune += step;
        since_cleanup += step;
        if since_cleanup >= std::time::Duration::from_secs(3600) {
            since_cleanup = std::time::Duration::ZERO;
            if let Err(err) = launcher.clean_unused().await {
                tracing::warn!(error = %err, "cleanup");
            }
        }
        if since_reap >= reaper {
            since_reap = std::time::Duration::ZERO;
            if let Err(err) = launcher.reap_once().await {
                tracing::warn!(error = %err, "reaper");
            }
        }
        if since_purge >= purge {
            since_purge = std::time::Duration::ZERO;
            if launcher.settings.server {
                let _ = launcher.light_sweep().await;
            }
            if let Err(err) = launcher.purge_once() {
                tracing::warn!(error = %err, "purge");
            }
        }
        if !prune.is_zero() && since_prune >= prune {
            since_prune = std::time::Duration::ZERO;
            if let Err(err) = launcher.prune_once().await {
                tracing::warn!(error = %err, "prune");
            }
        }
    }
}

/// How a job that held a container ended. A timeout the worker itself
/// enforced stays a timeout. Otherwise the job was interrupted when the
/// container is gone (no exit code), or when it stopped with a non-zero code
/// while the worker was not running: nobody saw why.
fn end_reason(timed_out: bool, exit_code: Option<i64>, witnessed: bool) -> &'static str {
    match (timed_out, exit_code) {
        (true, _) => REASON_TIMEOUT,
        (false, None) => REASON_INTERRUPTED,
        (false, Some(code)) if code != 0 && !witnessed => REASON_INTERRUPTED,
        (false, Some(_)) => REASON_EXITED,
    }
}

pub(crate) fn user_active(
    min_idle_secs: u64,
    feed: Option<crate::host::Feed>,
) -> Option<UserActive> {
    let idle_secs = feed?.idle_secs?;
    (min_idle_secs > 0 && idle_secs < min_idle_secs).then_some(UserActive {
        idle_secs,
        needed_secs: min_idle_secs,
    })
}

pub fn callback_body(job: &JobRecord) -> Value {
    let mut body = json!({
        "id": job.id,
        "job_key": job.job_key,
        "image": job.image,
        "status": job.status(),
        "exit_code": job.exit_code,
        "reason": job.reason,
        "started_at": job.started_at,
        "ended_at": job.ended_at,
        "duration_secs": job.duration_secs(),
    });
    // Present only when true, so every other body is what it always was.
    if job.oom_killed {
        body["oom_killed"] = Value::Bool(true);
    }
    // A small script of the web panel (0.4.12): what its caller knows it by.
    if let Some((id, key)) = crate::quick::known_as(job) {
        body["run"] = json!({"id": id, "job_key": key});
    }
    body
}

pub fn metrics_text(slots: Slots, counts: crate::store::JobCounts) -> String {
    format!(
        "\
# HELP shutup_and_run_build_info The release this process runs (0.2.58).
# TYPE shutup_and_run_build_info gauge
shutup_and_run_build_info{{version=\"{version}\"}} 1
# HELP shutup_and_run_slots_total Effective slot capacity.
# TYPE shutup_and_run_slots_total gauge
shutup_and_run_slots_total {total}
# HELP shutup_and_run_slots_used Running containers and accepted jobs still starting.
# TYPE shutup_and_run_slots_used gauge
shutup_and_run_slots_used {used}
# HELP shutup_and_run_slots_free Slots left after usage and repeat reservations. Check draining separately.
# TYPE shutup_and_run_slots_free gauge
shutup_and_run_slots_free {free}
# HELP shutup_and_run_draining 1 while new jobs are refused.
# TYPE shutup_and_run_draining gauge
shutup_and_run_draining {draining}
# HELP shutup_and_run_jobs_started_total Jobs recorded in SQLite, including those still running.
# TYPE shutup_and_run_jobs_started_total counter
shutup_and_run_jobs_started_total {started}
# HELP shutup_and_run_jobs_finished_total Jobs that have ended.
# TYPE shutup_and_run_jobs_finished_total counter
shutup_and_run_jobs_finished_total {finished}
# HELP shutup_and_run_jobs_timeout_total Jobs ended with reason timeout_kill.
# TYPE shutup_and_run_jobs_timeout_total counter
shutup_and_run_jobs_timeout_total {timeouts}
",
        version = env!("CARGO_PKG_VERSION"),
        total = slots.total,
        used = slots.used,
        free = slots.free,
        draining = if slots.draining { 1 } else { 0 },
        started = counts.started,
        finished = counts.finished,
        timeouts = counts.timeouts,
    )
}

fn unavailable(err: RuntimeError) -> LaunchError {
    // Once a minute at most (#116): a Docker that is down is asked by
    // every health check, push and pass, and said once is enough.
    static SAID: std::sync::atomic::AtomicU64 = std::sync::atomic::AtomicU64::new(0);
    let now = crate::status::now_unix().max(0) as u64;
    let said = SAID.load(std::sync::atomic::Ordering::Relaxed);
    if now.saturating_sub(said) >= 60
        && SAID
            .compare_exchange(
                said,
                now,
                std::sync::atomic::Ordering::Relaxed,
                std::sync::atomic::Ordering::Relaxed,
            )
            .is_ok()
    {
        tracing::warn!(error = %err, "docker");
    } else {
        tracing::debug!(error = %err, "docker");
    }
    LaunchError::Unavailable("docker is unavailable".into())
}

fn store_err(err: StoreError) -> LaunchError {
    tracing::warn!(error = %err, "sqlite");
    LaunchError::Unavailable("job history is unavailable".into())
}

/// The seconds a caller should wait before sending a refused job again,
/// for `Retry-After`: short for a full machine, which frees a slot as soon
/// as a job ends; long for a disk or a window, which do not clear by
/// themselves soon. None for a refusal that waiting does not lift.
pub fn retry_after_secs(err: &LaunchError) -> Option<u64> {
    match err {
        LaunchError::NoSlots { .. }
        | LaunchError::KeyBusy(_)
        | LaunchError::Files(crate::robotfiles::Refusal::InUse { .. }) => Some(15),
        LaunchError::Files(_) => None,
        LaunchError::RepeatsFull { .. } => None,
        LaunchError::Committed(_) => Some(30),
        LaunchError::LowResources(short) if short.resource == "disk" => Some(600),
        LaunchError::LowResources(_) => Some(60),
        LaunchError::UserActive(_) => Some(60),
        LaunchError::Draining
        | LaunchError::NotLending(_)
        | LaunchError::SafetyBlocked(_)
        | LaunchError::AuthorizationRequired(_) => Some(300),
        LaunchError::BadRequest(_)
        | LaunchError::Forbidden
        | LaunchError::ManagedMode
        | LaunchError::ImageNotPresent(_)
        | LaunchError::JobsMode
        | LaunchError::AlreadyRunning
        | LaunchError::Unavailable(_) => None,
    }
}

/// The label of a refusal in `/metrics`, and its `reason` in the answer.
pub fn refusal_reason(err: &LaunchError) -> &'static str {
    match err {
        LaunchError::BadRequest(_) => "bad_request",
        LaunchError::Forbidden => "not_allowlisted",
        LaunchError::NoSlots { .. } => "no_slots",
        LaunchError::RepeatsFull { .. } => "repeats_full",
        LaunchError::Draining => "draining",
        LaunchError::LowResources(short) if short.resource == "disk" => "low_disk",
        LaunchError::LowResources(_) => "low_memory",
        LaunchError::Committed(_) => "memory_committed",
        LaunchError::KeyBusy(_) => "concurrency_key_busy",
        LaunchError::Files(refusal) => match refusal {
            crate::robotfiles::Refusal::Off => "files_off",
            crate::robotfiles::Refusal::InUse { .. } => "files_in_use",
            crate::robotfiles::Refusal::Full { .. } => "files_full",
        },
        LaunchError::UserActive(_) => "user_active",
        LaunchError::NotLending(_) => "not_lending",
        LaunchError::SafetyBlocked(_) => "safety_blocked",
        LaunchError::AuthorizationRequired(_) => "authorization_required",
        LaunchError::ManagedMode => "managed_mode",
        LaunchError::ImageNotPresent(_) => "image_not_present",
        LaunchError::JobsMode | LaunchError::AlreadyRunning => "other",
        LaunchError::Unavailable(_) => "unavailable",
    }
}

pub fn valid_container_id(id: &str) -> bool {
    (1..=64).contains(&id.len()) && id.chars().all(|c| c.is_ascii_hexdigit())
}

/// 32 hex characters. Unique on this machine: the time, a counter, the process
/// id, and the standard library's per-process random hash seed, hashed together.
pub(crate) fn random_id() -> String {
    use sha2::{Digest, Sha256};
    use std::hash::{BuildHasher, Hasher};
    static SEQ: AtomicU64 = AtomicU64::new(0);
    let n = SEQ.fetch_add(1, Ordering::Relaxed);
    let nanos = std::time::SystemTime::now()
        .duration_since(std::time::UNIX_EPOCH)
        .map(|d| d.as_nanos())
        .unwrap_or(0);
    let seed = std::collections::hash_map::RandomState::new()
        .build_hasher()
        .finish();
    let digest = Sha256::digest(format!("{nanos}-{n}-{}-{seed}", std::process::id()));
    digest[..16].iter().map(|b| format!("{b:02x}")).collect()
}

fn clip_logs(text: &str, lines: usize) -> String {
    let mut kept: Vec<&str> = text.lines().collect();
    if kept.len() > lines {
        kept = kept.split_off(kept.len() - lines);
    }
    let mut joined = kept.join("\n");
    if text.ends_with('\n') && !joined.is_empty() {
        joined.push('\n');
    }
    if joined.len() > 256 * 1024 {
        let mut start = joined.len() - 256 * 1024;
        while start < joined.len() && !joined.is_char_boundary(start) {
            start += 1;
        }
        joined = joined[start..].to_string();
    }
    joined
}

#[cfg(test)]
mod tests;
