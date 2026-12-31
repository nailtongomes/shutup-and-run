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

    /// What the machine says about itself now. A handful of small reads.
    pub(crate) fn read_machine(&self) -> crate::safety::Readings {
        if let Some(given) = *self.readings.lock().expect("readings") {
            return given;
        }
        crate::safety::Readings::read(
            self.settings.worker_os == "windows" && !self.settings.scripts,
            &crate::resources::disk_path(&self.settings.history_path),
        )
    }

    /// Readings to use instead of the machine's own.
    #[cfg(test)]
    pub fn set_readings(&self, readings: crate::safety::Readings) {
        *self.readings.lock().expect("readings") = Some(readings);
    }

    /// What `GET /health` says of the machine: its memory, the disk Docker
    /// writes to, its CPUs and load, the minimums a new job needs, what is
    /// short now, and the last cleanup. Small reads, fresh every time.
    pub fn machine_health(&self) -> Value {
        let machine = self.read_machine();
        let inner = machine.inner;
        let shortage = self.shortage_for(None, &machine);
        let mut health = json!({
            "profile": crate::status::Limits::of(&self.settings).profile,
            // 0.3.13: `windows` for a Windows server, which before 0.3.14
            // updates at the machine (`UPGRADE_UNAVAILABLE`).
            "os": self.settings.worker_os,
            // 0.4.10: `x86_64` or `aarch64`, as in a poll.
            "arch": std::env::consts::ARCH,
            "cpus": inner.cpus,
            "load1": inner.load1,
            "memory_total_bytes": inner.memory_total,
            "memory_available_bytes": inner.memory_available,
            "min_free_memory_bytes": self.effective().min_free_memory,
            "disk_free_bytes": inner.disk_free,
            "min_free_disk_bytes": self.settings.min_free_disk,
            "shortage": shortage.map(|s| json!({
                "resource": s.resource,
                "free_bytes": s.free_bytes,
                "needed_bytes": s.needed_bytes,
            })),
            "last_cleanup": self.last_cleanup(),
        });
        if self.settings.server {
            // 0.4.2: what a job may use here, and a Windows server's own
            // measure of its processors (it has no load) and its network.
            health["max_job_cpus"] = json!(self.settings.max_job_cpus);
            // 0.4.9: what the jobs hold of the memory they may hold together,
            // and how many the memory takes at once, by the tasks of the week.
            let now = self.effective();
            if let Some(total) = inner.memory_total {
                let quota = total.saturating_sub(now.min_free_memory);
                health["memory_for_jobs_bytes"] = json!(quota);
                health["memory_reserved_bytes"] = json!(self.store.committed_memory().ok());
                health["jobs_fit"] = json!(now.max_job_memory.map(|limit| crate::capacity::fit(
                    quota,
                    limit,
                    &self.tasks_seen(false)
                )));
            }
            health["max_job_memory_bytes"] = json!(self.effective().max_job_memory);
            health["cpu_busy_cores"] = json!(self.usage.busy_cores());
            health["network_bytes_per_sec"] = json!(self.usage.network_per_sec());
            health["maintenance"] = self.worker.brief(self.now(), &self.settings);
        }
        health
    }

    /// Set when the machine has too little memory or disk for one more job.
    /// Read fresh every time: it is two small reads, and it clears by itself.
    pub fn shortage(&self) -> Option<crate::resources::Shortage> {
        self.shortage_for(None, &self.read_machine())
    }

    /// On a shared PC a job that asks for more memory than the usual needs
    /// that much free, not the usual: its limit is what it may come to use.
    fn shortage_for(
        &self,
        job_memory: Option<i64>,
        machine: &crate::safety::Readings,
    ) -> Option<crate::resources::Shortage> {
        let disk = self.settings.min_free_disk;
        let mut memory = self.effective().min_free_memory;
        if self.settings.shared_pc && memory > 0 {
            memory = memory.max(job_memory.unwrap_or(0).max(0) as u64);
        }
        if memory == 0 && disk == 0 {
            return None;
        }
        let free = crate::resources::Free {
            memory: machine.inner.memory_available,
            disk: machine.inner.disk_free,
        };
        crate::resources::shortage(free, memory, disk)
    }

    /// Whether one more job with this memory limit fits beside the limits of
    /// the jobs that have not ended. A different question from
    /// `shortage_for`: a job that has just started uses little of its limit,
    /// so the memory free now says nothing of what the jobs may come to use
    /// together. Only on a shared PC and a server, where every container has a limit;
    /// without a reading of the machine's total, nothing to compare with.
    fn committed_for(
        &self,
        job_memory: Option<i64>,
        machine: &crate::safety::Readings,
    ) -> Result<Option<Committed>, LaunchError> {
        let (true, Some(job), Some(total)) = (
            self.settings.commits_memory(),
            job_memory,
            machine.inner.memory_total,
        ) else {
            return Ok(None);
        };
        let quota = total.saturating_sub(self.effective().min_free_memory);
        let committed = self.store.committed_memory().map_err(store_err)? + self.apps.memory();
        let needed = job.max(0) as u64;
        Ok(
            (committed.saturating_add(needed) > quota).then_some(Committed {
                committed_bytes: committed,
                quota_bytes: quota,
                needed_bytes: needed,
            }),
        )
    }

    /// Is it safe for the owner of this computer to start one more job, and
    /// did the owner agree to the risks there are? Only under the shared-PC
    /// profile; elsewhere the answer is always "open".
    pub fn safety(&self) -> crate::safety::Report {
        self.safety_with(&self.read_machine())
    }

    fn safety_with(&self, machine: &crate::safety::Readings) -> crate::safety::Report {
        if !self.settings.shared_pc {
            return crate::safety::Report::default();
        }
        let now = self.clock.now_unix() as i64;
        // A history that cannot be read is no reason to call the machine safe:
        // without the consent a warning still asks, and a block needs neither.
        let ooms = self
            .safety_store
            .oom_times(now - crate::safety::OOM_BREAKER_WINDOW_SECS)
            .unwrap_or_default();
        let consent = self.safety_store.safety_consent().ok().flatten();
        let assessment = crate::safety::assess(
            machine,
            &ooms,
            now,
            &mut self.latch.lock().expect("safety latch"),
        );
        crate::safety::Report::new(&assessment, consent)
    }

    /// Logs and records a change of the admission, once. Called from the
    /// status loop, so a number that moves every second writes nothing.
    fn note_safety(&self, report: &crate::safety::Report) {
        use crate::safety::Admission;
        let blocked: Vec<String> = report.blocked().iter().map(|f| f.code.clone()).collect();
        let now = (report.admission, blocked);
        let mut seen = self.safety_seen.lock().expect("safety seen");
        if seen.as_ref() == Some(&now) {
            return;
        }
        let was = seen.replace(now).map(|(admission, _)| admission);
        let why = report.waiting_for().unwrap_or_default();
        let at = self.clock.now_unix() as i64;
        if was == Some(Admission::Blocked) && report.admission != Admission::Blocked {
            tracing::info!("safety: the critical condition is over");
            let _ = self.safety_store.add_incident(at, "recovered", "");
        }
        match report.admission {
            Admission::Blocked => {
                tracing::warn!(%why, "safety: new jobs are blocked");
                let _ = self.safety_store.add_incident(at, "blocked", &why);
            }
            Admission::AuthorizationRequired => {
                tracing::warn!(%why, "safety: new jobs wait for the owner's authorization");
            }
            Admission::Open => {}
        }
    }

    /// The owner said yes, at this machine, to the warnings there are now.
    /// `channel` is where: the local page is the only caller in the service.
    pub fn authorize(
        &self,
        channel: &str,
    ) -> Result<crate::safety::Consent, crate::safety::GrantError> {
        let report = self.safety();
        crate::safety::grant(
            &self.safety_store,
            &report.needs_authorization,
            channel,
            self.clock.now_unix() as i64,
        )
    }

    pub fn revoke_authorization(&self, channel: &str) -> Result<bool, crate::safety::GrantError> {
        crate::safety::revoke(&self.safety_store, channel, self.clock.now_unix() as i64)
    }

    /// Reads a new job's counters a few times before the readings of every
    /// job, one in 30 s, reach it: many jobs end sooner than that (0.4.2).
    fn sample_early(self: &Arc<Self>, id: &str) {
        let launcher = Arc::downgrade(self);
        let id = id.to_string();
        tokio::spawn(async move {
            for wait in EARLY_SAMPLES {
                tokio::time::sleep(std::time::Duration::from_secs(wait)).await;
                let Some(launcher) = launcher.upgrade() else {
                    return;
                };
                launcher.sample_one(&id).await;
            }
        });
    }

    async fn sample_one(&self, id: &str) {
        let running =
            |job: Option<crate::store::JobRecord>| job.is_some_and(|job| !job.is_finished());
        if !running(self.store.get(id).ok().flatten()) {
            return;
        }
        let Ok(Some(read)) = self.runtime.stats(id).await else {
            return;
        };
        let mut samples = self.samples.lock().expect("samples");
        // Ended meanwhile: its row is closed, and nobody would take this away.
        if running(self.store.get(id).ok().flatten()) {
            samples.entry(id.to_string()).or_default().add(read);
        }
    }

    /// One reading of each running job's counters, kept until the job ends.
    /// A job that ends before its first reading has none. What it used so
    /// far also goes into its row, so the page and `jobs` show it while it
    /// runs; the end writes the last numbers over it.
    pub async fn sample_throttling(&self) {
        let Ok(ids) = self.store.running_ids() else {
            return;
        };
        let mut cpu_delta = 0;
        let mut measured = true;
        let used = ids.len();
        for id in ids {
            if self.starting.lock().await.contains(&id) {
                measured = false;
                continue;
            }
            if let Ok(Some(read)) = self.runtime.stats(&id).await {
                let sampled = {
                    let mut samples = self.samples.lock().expect("samples");
                    let sampled = samples.entry(id.clone()).or_default();
                    match read.cpu_ns.zip(sampled.ticked_ns) {
                        Some((now, last)) => cpu_delta += now.saturating_sub(last),
                        None => measured = false,
                    }
                    sampled.add(read);
                    sampled.ticked_ns = read.cpu_ns;
                    *sampled
                };
                let cpu_ms = sampled.cpu_ns.map(|ns| ns / 1_000_000);
                let _ =
                    self.store
                        .set_usage(&id, cpu_ms, sampled.memory_peak, sampled.network_bytes);
            } else {
                measured = false;
            }
        }
        if self.settings.server {
            self.sample_worker(used, measured.then_some(cpu_delta));
        }
    }

    /// Set while `min_idle_secs` is on and the Windows supervisor says the
    /// person touched the keyboard or mouse more recently than that. A
    /// reading that is missing or old does not block, like `shortage`.
    pub fn user_active(&self) -> Option<UserActive> {
        user_active(self.settings.min_idle_secs, crate::host::current())
    }

    /// Outside `lend_hours`, on a battery below the minimum, while the
    /// person presents, or on a metered network (`src/lending.rs`).
    pub fn lending_hold(&self) -> Option<crate::lending::Hold> {
        crate::lending::hold(
            self.settings.lend_hours.as_ref(),
            crate::host::current(),
            self.clock.now_unix() as i64,
            crate::lending::Accepts {
                metered: self.settings.lend_on_metered,
                presenting: self.settings.lend_on_presenting,
            },
        )
    }

    /// Why no new job starts now though a slot may be free.
    pub fn waiting_for(&self) -> Option<String> {
        let machine = self.read_machine();
        self.waiting_for_with(&self.safety_with(&machine), &machine)
    }

    fn waiting_for_with(
        &self,
        safety: &crate::safety::Report,
        machine: &crate::safety::Readings,
    ) -> Option<String> {
        safety
            .waiting_for()
            .or_else(|| self.shortage_for(None, machine).map(|s| s.to_string()))
            .or_else(|| {
                // A task that names no memory gets the machine's limit. With
                // no job running there is nothing committed to wait for.
                let job = self
                    .effective()
                    .max_job_memory
                    .map(|m| m.min(i64::MAX as u64) as i64);
                self.committed_for(job, machine)
                    .ok()
                    .flatten()
                    .filter(|c| c.committed_bytes > 0)
                    .map(|c| c.to_string())
            })
            .or_else(|| self.user_active().map(|u| u.to_string()))
            .or_else(|| self.lending_hold().map(|h| h.to_string()))
    }

    pub fn delivery(&self) -> crate::store::Delivery {
        self.store.delivery().unwrap_or_default()
    }

    pub fn last_cleanup(&self) -> Option<crate::store::Cleanup> {
        self.store.cleanup().ok().flatten()
    }

    /// Once a day: removes the images no job used for `UNUSED_DAYS`, and on
    /// a Windows PC the images no tag points at any more, then trims the
    /// WSL2 disk so a sparse one gives the space back to Windows. Not while
    /// a job is starting, which may be pulling one of them. None when it
    /// was not due.
    pub async fn clean_unused(&self) -> Result<Option<crate::store::Cleanup>, LaunchError> {
        if self.settings.server {
            return Ok(None);
        }
        let now = self.clock.now_unix() as i64;
        let due = self
            .store
            .cleanup()
            .map_err(store_err)?
            .is_none_or(|last| now - last.at >= CLEANUP_EVERY_SECS);
        if !due || !self.starting.lock().await.is_empty() {
            return Ok(None);
        }
        let disk = crate::resources::disk_path(&self.settings.history_path);
        let before = crate::resources::read(&disk).disk;
        let images = self.remove_unused_images(now).await?;
        let mut dangling = 0;
        if self.settings.worker_os == "windows" && !self.settings.scripts {
            // The distribution and its Docker are the worker's own; on a
            // Linux machine the daemon is the owner's, and so are its
            // untagged images.
            dangling = self.runtime.prune_dangling().await.unwrap_or_else(|err| {
                tracing::warn!(error = %err, "could not remove untagged images");
                0
            });
            let _ = tokio::task::spawn_blocking(crate::resources::trim_disk).await;
        }
        let after = crate::resources::read(&disk).disk;
        let freed = match (before, after) {
            (Some(before), Some(after)) => after.saturating_sub(before).max(dangling),
            _ => dangling,
        };
        let cleanup = crate::store::Cleanup {
            at: now,
            images,
            freed_bytes: freed,
        };
        self.store.set_cleanup(&cleanup).map_err(store_err)?;
        if images > 0 || freed > 0 {
            tracing::info!(
                images,
                freed = %crate::resources::human(freed),
                "removed what no job used for {UNUSED_DAYS} days"
            );
        }
        Ok(Some(cleanup))
    }

    /// Starts pulling `image` for jobs to come, unless it is being pulled
    /// already; answers at once. The allowlist applies, as to a job. Once
    /// there, the image counts as used now, so the cleanup keeps it.
    pub async fn prepare_image(self: &Arc<Self>, image: &str) -> Result<Prepare, LaunchError> {
        let image = image.trim();
        let settings = self.effective();
        if !quick(image, &settings) {
            check_image(image, &settings, false)?;
        }
        let _guard = self.slots.lock().await;
        if self.upgrading() {
            return Err(LaunchError::Draining);
        }
        let mut prepares = self.prepares.lock().expect("prepares");
        if let Some(running) = prepares.get(image).filter(|p| p.state == "pulling") {
            return Ok(running.clone());
        }
        let prepare = Prepare {
            image: image.to_string(),
            state: "pulling",
            started_at: Some(self.clock.now_unix() as i64),
            ended_at: None,
            pull_done_bytes: None,
            pull_total_bytes: None,
            error: None,
        };
        prepares.insert(image.to_string(), prepare.clone());
        drop(prepares);
        let launcher = self.clone();
        let name = image.to_string();
        tokio::spawn(async move { launcher.pull_prepared(name).await });
        Ok(prepare)
    }

    async fn pull_prepared(&self, image: String) {
        let progress = |done: u64, total: u64| {
            if let Some(p) = self.prepares.lock().expect("prepares").get_mut(&image) {
                p.pull_done_bytes = Some(done);
                p.pull_total_bytes = Some(total);
            }
        };
        let limit = std::time::Duration::from_secs(PULL_LIMIT_SECS);
        let began = std::time::Instant::now();
        let pulled = tokio::time::timeout(limit, self.runtime.pull(&image, &progress)).await;
        {
            let mut counters = self.counters.lock().expect("counters");
            counters.pulls += 1;
            counters.pull_secs += began.elapsed().as_secs_f64();
        }
        let now = self.clock.now_unix() as i64;
        let error = match pulled {
            Ok(Ok(())) => {
                self.counters
                    .lock()
                    .expect("counters")
                    .prepared
                    .insert(image.clone(), now);
                self.remember_pull(&image).await;
                if let Err(err) = self.store.touch_image(&image, now) {
                    tracing::warn!(%image, error = %err, "could not note a prepared image");
                }
                tracing::info!(%image, "image prepared");
                None
            }
            Ok(Err(err)) => {
                tracing::warn!(%image, error = %err, "could not prepare an image");
                Some(format!("failed to pull image: {err}"))
            }
            Err(_) => Some(format!(
                "image pull took more than {PULL_LIMIT_SECS} seconds"
            )),
        };
        if error.is_some() {
            self.counters.lock().expect("counters").prepare_failures += 1;
        }
        if let Some(p) = self.prepares.lock().expect("prepares").get_mut(&image) {
            p.state = if error.is_some() { "failed" } else { "ready" };
            p.ended_at = Some(now);
            p.error = error;
        }
    }

    /// Where `image` is: being prepared, ready, failed, or absent. A name
    /// not asked for since the process started is read from the machine.
    pub async fn image_state(&self, image: &str) -> Result<Prepare, LaunchError> {
        let image = image.trim();
        let settings = self.effective();
        if !quick(image, &settings) {
            check_image(image, &settings, true)?;
        }
        let known = self.prepares.lock().expect("prepares").get(image).cloned();
        if let Some(prepare) = known.clone().filter(|p| p.state != "ready") {
            return Ok(prepare);
        }
        let present = self.runtime.has_image(image).await;
        if !present {
            // Absent, or Docker does not answer: not the same thing (#116).
            self.runtime.running_ids().await.map_err(unavailable)?;
        }
        Ok(match known {
            // Prepared, and still here.
            Some(prepare) if present => prepare,
            _ => Prepare {
                image: image.to_string(),
                state: if present { "ready" } else { "absent" },
                started_at: None,
                ended_at: None,
                pull_done_bytes: None,
                pull_total_bytes: None,
                error: None,
            },
        })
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

    /// Admission looks for this image: nothing fetches it for a job.
    fn must_be_here(&self, image: &str) -> bool {
        if quick(image, &self.settings) {
            return false;
        }
        self.settings.pull_policy == PullPolicy::Never
            || (self.settings.scripts && crate::local::is(image))
    }

    /// Whether `image` is on the machine, asking Docker at most once per
    /// `IMAGE_SEEN_SECS` for an image that is. An absent one is asked
    /// every time, so a job sent the moment its preparation ends starts.
    async fn image_here(&self, image: &str) -> bool {
        let mut seen = self.seen_images.lock().await;
        let fresh = std::time::Duration::from_secs(IMAGE_SEEN_SECS);
        if seen.get(image).is_some_and(|at| at.elapsed() < fresh) {
            return true;
        }
        // shortcut: an image removed by hand (docker rmi) still counts as
        // here for up to IMAGE_SEEN_SECS; its job then fails at the start
        // instead of a 409. Ask Docker every time if that ever matters.
        let here = self.runtime.has_image(image).await;
        if here {
            seen.insert(image.to_string(), std::time::Instant::now());
        } else {
            seen.remove(image);
        }
        here
    }

    fn preparing(&self) -> usize {
        self.prepares
            .lock()
            .expect("prepares")
            .values()
            .filter(|p| p.state == "pulling")
            .count()
    }

    /// The images no job used (or that was prepared) since `UNUSED_DAYS`
    /// before `now` and no container uses. How many went.
    async fn remove_unused_images(&self, now: i64) -> Result<u64, LaunchError> {
        let mut images = 0u64;
        let cutoff = now - UNUSED_DAYS * 86_400;
        for image in self.store.images_unused_since(cutoff).map_err(store_err)? {
            match self.runtime.image_in_use(&image).await {
                Ok(true) => {}
                Ok(false) => match self.runtime.remove_image(&image).await {
                    Ok(()) => {
                        let _ = self.store.forget_image(&image);
                        self.seen_images.lock().await.remove(&image);
                        images += 1;
                    }
                    Err(err) => {
                        tracing::warn!(%image, error = %err, "could not remove an unused image")
                    }
                },
                Err(err) => {
                    tracing::warn!(%image, error = %err, "could not tell if an image is in use")
                }
            }
        }
        Ok(images)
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

    /// Answers as soon as the slot is taken and the row is written. The pull
    /// and the start happen afterwards, so a caller is not kept waiting on a
    /// registry and a full machine says so at once. A pull or start that
    /// fails ends the job with reason `start_failed`.
    pub async fn launch(
        self: &Arc<Self>,
        req: LaunchRequest,
    ) -> Result<LaunchOutcome, LaunchError> {
        self.launch_from(req, JobSource::Push).await
    }

    pub async fn launch_from(
        self: &Arc<Self>,
        req: LaunchRequest,
        source: JobSource,
    ) -> Result<LaunchOutcome, LaunchError> {
        if source == JobSource::Managed {
            return Err(LaunchError::BadRequest(
                "a managed run names its definition".into(),
            ));
        }
        let outcome = self.admit(req, source, None, None).await;
        if let Err(err) = &outcome {
            self.count_refusal(err);
        }
        outcome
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

    /// One run of the managed container `name`. Every check a pushed job
    /// passes, this passes too, and it takes a slot like one.
    pub async fn launch_managed(
        self: &Arc<Self>,
        name: &str,
        req: LaunchRequest,
    ) -> Result<JobRecord, LaunchError> {
        match self
            .admit(req, JobSource::Managed, Some(name), None)
            .await?
        {
            LaunchOutcome::Created(job) | LaunchOutcome::Existing(job) => Ok(job),
        }
    }

    /// A push with `repeat`, on a server: its first run, admitted like any
    /// push, and the repeat written with it. `req` has no `job_key`: the
    /// key, if any, is the repeat's.
    pub async fn launch_repeating(
        self: &Arc<Self>,
        req: LaunchRequest,
        repeat: Repeating<'_>,
    ) -> Result<JobRecord, LaunchError> {
        let outcome = self.admit(req, JobSource::Push, None, Some(repeat)).await;
        if let Err(err) = &outcome {
            if matches!(repeat, Repeating::New { .. }) {
                self.count_refusal(err);
            }
        }
        match outcome? {
            LaunchOutcome::Created(job) | LaunchOutcome::Existing(job) => Ok(job),
        }
    }

    /// A push with `repeat.cron` (0.3.1), or of a repeat already paused
    /// (0.4.14): checked like a push, its image there, and kept with its
    /// first start at the schedule's next time, or once it is resumed.
    /// Nothing starts now and no slot is taken: when it is due, the pass
    /// starts it like any repeat, owed the next free slot.
    pub async fn schedule_repeat(
        self: &Arc<Self>,
        req: LaunchRequest,
        row: crate::store::RepeatRow,
    ) -> Result<crate::store::RepeatRow, LaunchError> {
        let outcome = self.schedule_checked(req, row).await;
        if let Err(err) = &outcome {
            self.count_refusal(err);
        }
        outcome
    }

    async fn schedule_checked(
        self: &Arc<Self>,
        req: LaunchRequest,
        row: crate::store::RepeatRow,
    ) -> Result<crate::store::RepeatRow, LaunchError> {
        let Checked { spec, .. } = check_request(req, &self.effective(), JobSource::Push)?;
        let generation = self.worker.generation.load(Ordering::Acquire);
        if self.must_be_here(&spec.image) && !self.image_here(&spec.image).await {
            self.runtime.running_ids().await.map_err(unavailable)?;
            return Err(LaunchError::ImageNotPresent(spec.image));
        }
        let _guard = self.slots.lock().await;
        if self.settings.server
            && self.must_be_here(&spec.image)
            && generation != self.worker.generation.load(Ordering::Acquire)
            && !self.runtime.has_image(&spec.image).await
        {
            return Err(LaunchError::ImageNotPresent(spec.image));
        }
        if self.managed_mode()? {
            return Err(LaunchError::ManagedMode);
        }
        // Each kind has its own limit, as when it starts at once.
        let scheduled = serde_json::from_str::<crate::repeat::Plan>(&row.plan)
            .is_ok_and(|plan| plan.schedule().is_some());
        let of_cron = self.store.repeats_scheduled().map_err(store_err)?;
        let (have, limit) = if scheduled {
            (of_cron, crate::repeat::MAX_SCHEDULED)
        } else {
            let all = self.store.repeat_count().map_err(store_err)?;
            (all - of_cron, self.job_slots())
        };
        if have >= limit {
            return Err(LaunchError::RepeatsFull { limit, scheduled });
        }
        // One that would never start is said now, not when it is resumed.
        if row.paused_until > 0 {
            let machine = self.read_machine();
            never_fits(self.committed_for(spec.memory_bytes, &machine)?)?;
        }
        match self.store.insert_repeat(&row) {
            Ok(()) => Ok(row),
            Err(StoreError::Conflict) => Err(LaunchError::Unavailable(
                "a repeat with this job_key was created at the same moment: send it again".into(),
            )),
            Err(err) => Err(store_err(err)),
        }
    }

    /// Repeats owed a slot now. 0 on a history that cannot be read: the
    /// admission that follows reads it again and says so.
    fn repeats_waiting(&self) -> Result<usize, LaunchError> {
        self.store
            .repeats_waiting(self.now(), self.demand())
            .map_err(store_err)
    }

    async fn admit(
        self: &Arc<Self>,
        req: LaunchRequest,
        source: JobSource,
        managed: Option<&str>,
        repeat: Option<Repeating<'_>>,
    ) -> Result<LaunchOutcome, LaunchError> {
        let memory_named = req.memory_bytes.is_some();
        // A managed container's env may hold its secrets: no label there.
        let label = match managed {
            None => job_label(&req.env),
            Some(_) => None,
        };
        let run_mark = match managed {
            None => crate::quick::mark(&req.image, &req.env),
            Some(_) => None,
        };
        let Checked {
            spec,
            timeout,
            job_key,
            callback_url,
            concurrency_key,
            files,
        } = check_request(req, &self.effective(), source)?;
        // Before the slot lock: a burst does not wait in line for Docker's
        // answer about the image, and nothing is pulled in the middle of it.
        let generation = self.worker.generation.load(Ordering::Acquire);
        if self.must_be_here(&spec.image) && !self.image_here(&spec.image).await {
            // A Docker that does not answer is not an absent image (#116):
            // the caller retries, it does not prepare the image.
            self.runtime.running_ids().await.map_err(unavailable)?;
            return Err(LaunchError::ImageNotPresent(spec.image));
        }

        let guard = self.slots.lock().await;
        if self.settings.server
            && self.settings.pull_policy == PullPolicy::Never
            && generation != self.worker.generation.load(Ordering::Acquire)
            && !self.runtime.has_image(&spec.image).await
        {
            return Err(LaunchError::ImageNotPresent(spec.image));
        }
        let capacity = self.job_slots();
        // The two ways of working never mix: in managed mode nothing from
        // outside is admitted, and outside it no managed container starts.
        match (self.managed_mode()?, managed.is_some()) {
            (true, false) => return Err(LaunchError::ManagedMode),
            (false, true) => return Err(LaunchError::JobsMode),
            _ => {}
        }
        if let Some(name) = managed {
            if self
                .store
                .managed_running(name)
                .map_err(store_err)?
                .is_some()
            {
                return Err(LaunchError::AlreadyRunning);
            }
        }
        if self.draining()? {
            return Err(LaunchError::Draining);
        }
        match repeat {
            // A repeat stopped since the pass read it, or with a run that
            // has not ended: nothing to start.
            Some(Repeating::Run(id)) => match self.store.repeat(id).map_err(store_err)? {
                None => return Err(LaunchError::AlreadyRunning),
                Some(row) => {
                    if let Some(last) = &row.last_job {
                        if self
                            .store
                            .get(last)
                            .map_err(store_err)?
                            .is_some_and(|job| !job.is_finished())
                        {
                            return Err(LaunchError::AlreadyRunning);
                        }
                    }
                }
            },
            Some(Repeating::New { .. }) => {
                let limit = capacity;
                let waits = self.store.repeat_count().map_err(store_err)?
                    - self.store.repeats_scheduled().map_err(store_err)?;
                if waits >= limit {
                    return Err(LaunchError::RepeatsFull {
                        limit,
                        scheduled: false,
                    });
                }
            }
            None => {}
        }
        if let Some(key) = &job_key {
            if let Some(existing) = self.store.get_by_key(key).map_err(store_err)? {
                return Ok(LaunchOutcome::Existing(existing));
            }
        }
        let used = self.used_slots().await?;
        // A repeat due again has the next free slot: a push, or a new
        // repeat, waits behind it. A run of a repeat takes any free slot.
        // One that gives its turn (`yield`, 0.2.63) is not waited for, and
        // a push that takes a slot it would have had borrows its turn.
        let (waiting, borrows) = match repeat {
            Some(Repeating::Run(_)) => (0, false),
            _ if !self.settings.server => (0, false),
            _ => {
                let now = self.now();
                let demand = self.demand();
                let waiting = self.store.repeats_waiting(now, demand).map_err(store_err)?;
                let yielding = self
                    .store
                    .repeats_yielding(now, demand)
                    .map_err(store_err)?;
                (waiting, used + waiting + yielding >= capacity)
            }
        };
        if used + waiting >= capacity {
            if !matches!(repeat, Some(Repeating::Run(_))) {
                self.demand_at
                    .store(self.now(), std::sync::atomic::Ordering::Relaxed);
            }
            return Err(LaunchError::NoSlots {
                total: capacity,
                used,
                waiting,
            });
        }
        // Inside the slot lock, like the slots: two requests of one key
        // cannot both pass on the last place.
        if let Some(key) = &concurrency_key {
            let running = self.store.unfinished_with_key(key).map_err(store_err)?;
            if running >= self.settings.max_jobs_per_key as u64 {
                return Err(LaunchError::KeyBusy(KeyBusy {
                    concurrency_key: key.clone(),
                    running,
                    limit: self.settings.max_jobs_per_key,
                }));
            }
        }
        // The same: a robot's folder has one job at a time.
        if let Some(robot) = &files {
            self.robot_rests(robot)?;
            self.files_have_room()?;
        }
        // Inside the slot lock, so two requests cannot both pass on the
        // memory that only one of them will get. The computer's owner comes
        // first: a block, then the owner's say, then this job's own room.
        let machine = self.read_machine();
        let safety = self.safety_with(&machine);
        match safety.admission {
            crate::safety::Admission::Open => {}
            crate::safety::Admission::Blocked => {
                return Err(LaunchError::SafetyBlocked(
                    safety.blocked().into_iter().cloned().collect(),
                ))
            }
            crate::safety::Admission::AuthorizationRequired => {
                return Err(LaunchError::AuthorizationRequired(
                    safety.unauthorized().into_iter().cloned().collect(),
                ))
            }
        }
        let whole = self.committed_for(spec.memory_bytes, &machine)?;
        // A job whose limit alone is more than the machine commits to all
        // its jobs would wait forever, here or on the memory free: refused,
        // never cut down.
        never_fits(whole)?;
        if let Some(shortage) = self.shortage_for(spec.memory_bytes, &machine) {
            return Err(LaunchError::LowResources(shortage));
        }
        let reserved = self.reserve_for(
            spec.memory_bytes,
            memory_named || managed.is_some(),
            &spec.image,
            match repeat {
                Some(Repeating::Run(id)) => Some(id),
                // New: no run of its own yet.
                Some(Repeating::New { id, .. }) => Some(id),
                None => None,
            },
            label.as_deref(),
        )?;
        if let Some(committed) = self.committed_for(reserved, &machine)? {
            return Err(LaunchError::Committed(committed));
        }
        if let Some(active) = self.user_active() {
            return Err(LaunchError::UserActive(active));
        }
        if let Some(hold) = self.lending_hold() {
            return Err(LaunchError::NotLending(hold));
        }
        let id = random_id();
        let started_at = self.clock.now_unix() as i64;
        let record = NewJob {
            id: id.clone(),
            image: spec.image.clone(),
            job_key: job_key.clone(),
            started_at,
            callback_url,
            managed: managed.map(str::to_string),
            memory_limit: spec.memory_bytes,
            memory_reserved: reserved.filter(|_| reserved != spec.memory_bytes),
            memory_named,
            concurrency_key,
            repeat: match repeat {
                Some(Repeating::New { id, .. } | Repeating::Run(id)) => Some(id.to_string()),
                None => None,
            },
            label,
            run_mark,
            files: files.clone(),
        };
        // The repeat first, so its job is never without it; taken back if
        // the job cannot be written.
        if let Some(Repeating::New {
            id: repeat_id,
            job_key: repeat_key,
            request,
            plan,
        }) = repeat
        {
            let row = crate::store::RepeatRow {
                paused_until: 0,
                env_revision: 0,
                env_edit_id: None,
                id: repeat_id.to_string(),
                job_key: repeat_key.map(str::to_string),
                request: request.to_string(),
                plan: plan.to_string(),
                created_at: started_at,
                runs: 1,
                failures: 0,
                last_job: Some(id.clone()),
                accounted_job: None,
                next_at: crate::repeat::NOT_DUE,
                note: None,
                lent_to: None,
                may_yield: false,
            };
            match self.store.insert_repeat(&row) {
                Ok(()) => {}
                Err(StoreError::Conflict) => {
                    return Err(LaunchError::Unavailable(
                        "a repeat with this job_key was created at the same moment: send it again"
                            .into(),
                    ))
                }
                Err(err) => return Err(store_err(err)),
            }
        }
        let inserted = self.store.insert_running(&record);
        if inserted.is_err() {
            if let Some(Repeating::New { id: repeat_id, .. }) = repeat {
                let _ = self.store.delete_repeat(repeat_id);
            }
        }
        match inserted {
            Ok(()) => {
                if let Some(Repeating::Run(repeat_id)) = repeat {
                    self.store
                        .repeat_started(repeat_id, &id, crate::repeat::NOT_DUE)
                        .map_err(store_err)?;
                }
                if borrows {
                    if let Ok(Some(lent)) = self.store.lend_repeat(self.now(), &id) {
                        tracing::info!(repeat = %lent, job = %id, "repeat gave its turn to a push");
                    }
                }
            }
            // Another process changed the mode since the check above.
            Err(StoreError::Mode) if managed.is_some() => return Err(LaunchError::JobsMode),
            Err(StoreError::Mode) => return Err(LaunchError::ManagedMode),
            Err(StoreError::Conflict) => {
                // Another process won the job_key.
                if let Some(key) = &job_key {
                    if let Some(existing) = self.store.get_by_key(key).map_err(store_err)? {
                        return Ok(LaunchOutcome::Existing(existing));
                    }
                }
                return Err(LaunchError::Unavailable("job_key conflict".into()));
            }
            Err(err) => return Err(store_err(err)),
        }
        let saved = self
            .store
            .get(&id)
            .map_err(store_err)?
            .ok_or_else(|| LaunchError::Unavailable("job disappeared after insert".into()))?;
        self.starting.lock().await.insert(id.clone());
        drop(guard);

        tracing::info!(%id, image = %spec.image, timeout_secs = timeout, "job accepted");
        let launcher = self.clone();
        let accepted = std::time::Instant::now();
        tokio::spawn(async move {
            launcher
                .pull_and_start(id, spec, files, timeout, accepted)
                .await
        });
        Ok(LaunchOutcome::Created(saved))
    }

    /// Waits for a permit of `max_starting`, or for a stop asked meanwhile.
    /// The permit is held until `STARTING_SECS` after the container started,
    /// or until the job ends, if sooner.
    async fn start_permit(&self, id: &str) -> Option<tokio::sync::OwnedSemaphorePermit> {
        let starts = self.starts.as_ref()?;
        loop {
            if self.stops.lock().await.contains(id) {
                return None;
            }
            let wait = std::time::Duration::from_millis(250);
            match tokio::time::timeout(wait, starts.clone().acquire_owned()).await {
                Ok(Ok(permit)) => return Some(permit),
                Ok(Err(_)) => return None,
                Err(_) => continue,
            }
        }
    }

    /// The job no longer counts for `max_starting`.
    fn release_start(&self, id: &str) {
        self.permits.lock().expect("permits").remove(id);
    }

    async fn pull_and_start(
        self: &Arc<Self>,
        id: String,
        mut spec: StartSpec,
        files: Option<String>,
        timeout: u64,
        accepted: std::time::Instant,
    ) {
        // Kept where the job's end finds it, before anything can end.
        if let Some(permit) = self.start_permit(&id).await {
            self.permits
                .lock()
                .expect("permits")
                .insert(id.clone(), permit);
        }
        let stopped_early = self.stops.lock().await.contains(&id);
        // A pull that hangs would hold the slot forever. Its limit is its
        // own, not the job's: a short job of a big image on a slow line still
        // starts, and a long job does not let a stuck pull hold the slot.
        let limit = std::time::Duration::from_secs(PULL_LIMIT_SECS);
        // How far the download is, on the job's row for `jobs`, the page
        // and `status`; cleared once the pull is over, however it ended.
        let progress = |done: u64, total: u64| {
            let _ = self.store.set_pull(&id, Some((done, total)));
        };
        // The light image comes by itself, once: its tag says its content.
        let policy = match quick(&spec.image, &self.settings) {
            true if !self.settings.scripts => PullPolicy::Missing,
            _ => self.settings.pull_policy,
        };
        let skip = stopped_early
            || match policy {
                PullPolicy::Always => false,
                // Admission saw it here.
                PullPolicy::Never => true,
                PullPolicy::Missing => self.runtime.has_image(&spec.image).await,
            };
        let pulled = if skip {
            if !stopped_early {
                self.counters.lock().expect("counters").pulls_skipped += 1;
            }
            Ok(Ok(()))
        } else {
            let began = std::time::Instant::now();
            let pulled =
                tokio::time::timeout(limit, self.runtime.pull(&spec.image, &progress)).await;
            let mut counters = self.counters.lock().expect("counters");
            counters.pulls += 1;
            counters.pull_secs += began.elapsed().as_secs_f64();
            pulled
        };
        let _ = self.store.set_pull(&id, None);
        let stopped = self.stops.lock().await.remove(&id);
        let failure = match pulled {
            _ if stopped => Some("stopped before it started"),
            Err(_) => Some("image pull timed out"),
            Ok(Err(err)) => {
                tracing::warn!(%id, image = %spec.image, error = %err, "pull failed");
                Some("failed to pull image")
            }
            Ok(Ok(())) => {
                if !skip && self.settings.server {
                    self.remember_pull(&spec.image).await;
                }
                spec.deadline_unix = self.clock.now_unix().saturating_add(timeout);
                // The owner's certificate, when the machine shares one. Staged
                // per job and never logged: only the failure's kind is.
                let staged = if self.settings.certificate_enabled {
                    crate::certificate::stage(&self.settings, &id, &mut spec)
                } else {
                    Ok(())
                };
                let foldered = match (&files, &self.effective().robot_files) {
                    (Some(robot), Some(storage)) => {
                        storage.stage(robot, self.settings.scripts, &mut spec)
                    }
                    // Turned off since it was let in: not a run with nothing.
                    (Some(_), None) => Err(std::io::ErrorKind::NotFound.into()),
                    (None, _) => Ok(()),
                };
                match staged {
                    _ if foldered.is_err() => {
                        tracing::warn!(%id, error = ?foldered.err(), "robot files");
                        Some("the robot's folder of files could not be made on this server")
                    }
                    Err(err) => {
                        tracing::warn!(%id, error = %err, "certificate passthrough");
                        Some("certificate passthrough is on, but the certificate could not be given to the job")
                    }
                    Ok(()) => match self.runtime.start(&id, &spec).await {
                        Ok(()) => {
                            if let Ok(Some(digest)) = self.runtime.image_id(&id).await {
                                if let Err(err) = self.store.set_image_id(&id, &digest) {
                                    tracing::warn!(%id, error = %err, "could not record image identity");
                                }
                            }
                            let mut counters = self.counters.lock().expect("counters");
                            counters.starts += 1;
                            if self.settings.server {
                                self.worker.started(self.now());
                            }
                            counters.start_secs += accepted.elapsed().as_secs_f64();
                            None
                        }
                        Err(err) => {
                            tracing::warn!(%id, image = %spec.image, error = %err, "start failed");
                            Some("failed to start container")
                        }
                    },
                }
            }
        };
        if let Some(message) = failure {
            crate::certificate::unstage(&self.settings, &id);
            // Close the row before the slot is released, so a status request
            // cannot find the id neither starting nor recorded as failed.
            let ended = self.clock.now_unix() as i64;
            let reason = if stopped {
                REASON_LAUNCHER
            } else {
                REASON_START_FAILED
            };
            match self.store.finish(&id, ended, None, reason, message) {
                Ok(Some(job)) => {
                    if self.settings.server {
                        self.worker.ended(ended, &job);
                    }
                    self.fire_callback(&job)
                }
                Ok(None) => {}
                Err(err) => tracing::warn!(%id, error = %err, "could not record start failure"),
            }
        }
        self.starting.lock().await.remove(&id);
        if failure.is_none() {
            self.sample_early(&id);
        }
        // A started container keeps its permit for its first seconds.
        if failure.is_some() {
            self.release_start(&id);
        } else if self.permits.lock().expect("permits").contains_key(&id) {
            let launcher = self.clone();
            let id = id.clone();
            tokio::spawn(async move {
                tokio::time::sleep(std::time::Duration::from_secs(STARTING_SECS)).await;
                launcher.release_start(&id);
            });
        }
        // A stop asked between the pull and the start.
        if failure.is_none() && self.stops.lock().await.contains(&id) {
            let _ = self.stop(&id).await;
        }
    }

    /// Stops a job on a person's word: SIGTERM, SIGKILL 10 seconds later
    /// (`bollard_rt::KILL_GRACE_SECS`), and the row says
    /// `launcher_kill`. A job still pulling its image ends before it starts.
    /// `Ok(false)` when there is no such unfinished job.
    pub async fn stop(&self, id: &str) -> Result<bool, LaunchError> {
        match self.store.get(id).map_err(store_err)? {
            Some(job) if !job.is_finished() => {}
            _ => return Ok(false),
        }
        self.stops.lock().await.insert(id.to_string());
        if self.starting.lock().await.contains(id) {
            return Ok(true);
        }
        let code = match self.runtime.kill(id).await {
            Ok(()) => Some(137),
            // It may have ended by itself a moment ago.
            Err(err) => match self.runtime.inspect(id).await.map_err(unavailable)? {
                Inspected::Exited { exit_code } => Some(exit_code),
                Inspected::NotFound => None,
                Inspected::Running => {
                    self.stops.lock().await.remove(id);
                    return Err(unavailable(err));
                }
            },
        };
        self.complete(id, code, true).await;
        tracing::info!(%id, "stopped on request");
        Ok(true)
    }

    /// Running containers plus jobs accepted and not started yet.
    pub(crate) async fn used_slots(&self) -> Result<usize, LaunchError> {
        // The jobs starting first, then Docker's list. A job leaves
        // `starting` only once its container runs, so one that finished
        // starting in between is in the list; one in both counts once.
        // Read the other way round, a container started during the list
        // was in neither, and a slot looked free that was not.
        let starting = self.starting.lock().await.clone();
        let running = self.runtime.running_ids().await.map_err(unavailable)?;
        let started = running.iter().filter(|id| !starting.contains(*id)).count();
        Ok(started + starting.len())
    }

    /// Wait until no job is between accepted and started. Shutdown calls this
    /// so a restart does not drop a job that was already answered with 202.
    pub async fn settled(&self) {
        while !self.starting.lock().await.is_empty() {
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
        }
    }

    pub async fn job(&self, id: &str, with_logs: bool) -> Result<Option<JobRecord>, LaunchError> {
        if !valid_container_id(id) {
            return Ok(None);
        }
        let Some(mut record) = self.store.get(id).map_err(store_err)? else {
            return Ok(None);
        };
        if !record.is_finished() && !self.starting.lock().await.contains(id) {
            match self.runtime.inspect(id).await.map_err(unavailable)? {
                Inspected::Running => {}
                Inspected::Exited { exit_code } => {
                    self.complete(id, Some(exit_code), true).await;
                    if let Some(updated) = self.store.get(id).map_err(store_err)? {
                        record = updated;
                    }
                }
                Inspected::NotFound => {
                    self.complete(id, None, true).await;
                    if let Some(updated) = self.store.get(id).map_err(store_err)? {
                        record = updated;
                    }
                }
            }
        }
        if !with_logs {
            record.logs = None;
        } else if self.starting.lock().await.contains(id) {
            record.logs = Some(String::new());
        } else if !record.is_finished() {
            record.logs = self
                .runtime
                .tail_logs(id, self.settings.log_lines)
                .await
                .ok();
        } else if record.logs.is_none() {
            record.logs = Some(String::new());
        }
        Ok(Some(record))
    }

    /// All that is kept of a job's output, at most `joblogs::MAX_BYTES`
    /// (0.4.11): of one that runs, from Docker; of one that ended, its file
    /// (7 days), else the last lines in the history. And which of them.
    pub async fn whole_log(&self, job: &JobRecord) -> (String, &'static str) {
        let limit = crate::joblogs::MAX_BYTES;
        if !job.is_finished() {
            if let Ok(output) = self.runtime.output(&job.id, limit).await {
                return (String::from_utf8_lossy(&output).into_owned(), "job");
            }
        } else if let Ok(output) =
            std::fs::read(crate::joblogs::path(&self.settings.history_path, &job.id))
        {
            return (String::from_utf8_lossy(&output).into_owned(), "file");
        }
        (job.logs.clone().unwrap_or_default(), "history")
    }

    /// Called from the Docker die event and from the reaper.
    pub async fn on_exit(&self, id: &str, exit_code: i64) {
        self.complete(id, Some(exit_code), true).await;
    }

    /// `witnessed` is false for a container found stopped when the worker
    /// started: it ended while nobody was watching.
    async fn complete(&self, id: &str, exit_code: Option<i64>, witnessed: bool) {
        // A second notification must not delete the container while the
        // winner is still copying its output and disk usage.
        let _finish = if self.settings.server {
            Some(self.worker.finish(id).lock().await)
        } else {
            None
        };
        let Some(current) = self.store.get(id).ok().flatten() else {
            return;
        };
        if current.is_finished() {
            if !self.settings.server {
                let _ = self.runtime.remove(id).await;
            }
            return;
        }
        let timed_out = self.timeouts.lock().await.contains(id);
        let reason = if !timed_out && self.stops.lock().await.contains(id) {
            REASON_LAUNCHER
        } else {
            end_reason(timed_out, exit_code, witnessed)
        };
        // Asked while the container still exists, and written on the row
        // before it is closed, so the callback is built with it.
        let oom = exit_code.is_some() && self.runtime.oom_killed(id).await.unwrap_or(false);
        if oom {
            let _ = self.store.mark_oom(id);
        }
        let logs = self
            .runtime
            .tail_logs(id, self.settings.log_lines)
            .await
            .unwrap_or_default();
        let logs = clip_logs(&logs, self.settings.log_lines);
        // A timeout or a stop sends SIGTERM and, 10 seconds later, SIGKILL.
        // The row says 137 either way, as it did when it was SIGKILL alone,
        // whatever the job answered to SIGTERM: callers read 137 as killed.
        let code = if timed_out || reason == REASON_LAUNCHER {
            Some(137)
        } else {
            exit_code
        };
        // A Windows server still has the whole of what the job used, however
        // short it was; a container's counters went with it.
        if self.settings.scripts {
            if let Ok(Some(read)) = self.runtime.stats(id).await {
                let mut samples = self.samples.lock().expect("samples");
                samples.entry(id.to_string()).or_default().add(read);
            }
        }
        let ended = self.clock.now_unix() as i64;
        // The container has stopped, so its copies of the certificate go.
        crate::certificate::unstage(&self.settings, id);
        match self.store.finish(id, ended, code, reason, &logs) {
            Ok(Some(job)) => {
                self.release_start(id);
                if self.settings.server {
                    self.worker.ended(ended, &job);
                }
                // Only the call that closed the row: the die event and a
                // status request can both get here for the same job.
                let sampled = self.samples.lock().expect("samples").remove(id);
                if let Some(sampled) = sampled {
                    let cpu_ms = sampled.cpu_ns.map(|ns| ns / 1_000_000);
                    let _ = self.store.set_usage(
                        id,
                        cpu_ms,
                        sampled.memory_peak,
                        sampled.network_bytes,
                    );
                }
                self.note_resource_incidents(&job, sampled.and_then(|s| s.throttling));
                // Before the container goes, with its output and what it
                // wrote to its own disk.
                self.save_output(id).await;
                if let Ok(Some(bytes)) = self.runtime.disk_written(id).await {
                    let _ = self.store.set_disk(id, bytes);
                }
                self.timeouts.lock().await.remove(id);
                self.stops.lock().await.remove(id);
                self.remove_finished(id).await;
                self.fire_callback(&job);
                if let Ok(Some(robot)) = self.store.files_of(id) {
                    self.measure_files(Some(robot)).await;
                }
                self.managed_changed.notify_one();
                // A job that never started does not wake the poller: a task
                // whose image cannot be pulled must not be asked for in a loop.
                self.job_ended.notify_one();
                self.give_back_memory();
            }
            Ok(None) => {
                if !self.settings.server {
                    let _ = self.runtime.remove(id).await;
                }
            }
            Err(err) => tracing::warn!(%id, error = %err, "could not finish job"),
        }
    }

    /// On a Windows PC, once the last running job has ended, the WSL2 VM
    /// drops the cache that job filled, so `vmmemWSL` hands the memory back
    /// to Windows instead of keeping it until WSL restarts. Linux keeps its
    /// cache: that machine is the owner's, and the cache is its business.
    fn give_back_memory(&self) {
        if self.settings.worker_os != "windows" || self.settings.scripts {
            return;
        }
        if !self
            .store
            .running_ids()
            .map(|ids| ids.is_empty())
            .unwrap_or(false)
        {
            return;
        }
        tokio::task::spawn_blocking(|| match crate::memory::give_back() {
            Ok(()) => tracing::info!("gave the memory of the last job back to Windows"),
            Err(err) => tracing::warn!(error = %err, "could not drop the WSL2 cache"),
        });
    }

    /// The job's log file. A failure is a warning: the job has ended either
    /// way, and the worker goes on.
    async fn save_output(&self, id: &str) {
        let limit = crate::joblogs::MAX_BYTES;
        let output = match self
            .runtime
            .output(
                id,
                if self.settings.server {
                    2 * limit + 1
                } else {
                    limit
                },
            )
            .await
        {
            Ok(output) => output,
            Err(err) => {
                self.worker.read_errors.fetch_add(1, Ordering::Relaxed);
                tracing::warn!(%id, error = %err, "job log: could not read the output");
                return;
            }
        };
        if output.len() > limit {
            self.worker.truncated.fetch_add(1, Ordering::Relaxed);
        }
        if let Err(err) = crate::joblogs::save(
            &self.settings.history_path,
            id,
            crate::joblogs::clip(&output, limit),
        ) {
            self.worker.write_errors.fetch_add(1, Ordering::Relaxed);
            tracing::warn!(%id, error = %err, "job log: could not write it");
        } else {
            self.worker.captured.fetch_add(1, Ordering::Relaxed);
        }
    }

    /// What a running job printed so far, from Docker, for the local page.
    /// None for a job that is not running: its log file has it.
    pub async fn live_output(&self, id: &str) -> Option<Vec<u8>> {
        let job = self.store.get(id).ok().flatten()?;
        if job.is_finished() {
            return None;
        }
        self.runtime
            .output(id, crate::joblogs::MAX_BYTES)
            .await
            .ok()
    }

    /// Where the local page and the API reach the screen of job `id`: only with
    /// `screen_view` on, only while the job runs, and only the address the
    /// daemon gives for its container.
    pub async fn screen_address(&self, id: &str) -> Option<std::net::SocketAddr> {
        if !self.settings().screen_view || !valid_container_id(id) {
            return None;
        }
        let job = self.store.get(id).ok().flatten()?;
        if job.is_finished() {
            return None;
        }
        self.runtime.screen_address(id).await.ok().flatten()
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

    pub async fn reap_once(&self) -> Result<Vec<String>, LaunchError> {
        let now = self.clock.now_unix();
        let ids = self.runtime.list_expired(now).await.map_err(unavailable)?;
        let mut killed = Vec::new();
        for id in ids {
            self.timeouts.lock().await.insert(id.clone());
            if let Err(err) = self.runtime.kill(&id).await {
                tracing::warn!(%id, error = %err, "failed to kill expired container");
                continue;
            }
            self.complete(&id, Some(137), true).await;
            tracing::info!(%id, "timeout: container killed");
            killed.push(id);
        }
        Ok(killed)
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

    /// After a restart, close rows whose containers are already gone and send
    /// any callback that was missed while the process was down.
    pub async fn reconcile(&self) {
        let ids = match self.store.running_ids() {
            Ok(ids) => ids,
            Err(err) => {
                tracing::warn!(error = %err, "reconcile");
                return;
            }
        };
        for id in ids {
            match self.runtime.inspect(&id).await {
                Ok(Inspected::Running) => {}
                Ok(Inspected::Exited { exit_code }) => {
                    self.complete(&id, Some(exit_code), false).await
                }
                Ok(Inspected::NotFound) => self.complete(&id, None, false).await,
                Err(err) => tracing::warn!(%id, error = %err, "reconcile inspect failed"),
            }
        }
        // Certificate copies of jobs that ended while this process was down.
        let running: HashSet<String> = self
            .store
            .running_ids()
            .unwrap_or_default()
            .into_iter()
            .collect();
        crate::certificate::sweep(&self.settings, &running);
    }

    fn fire_callback(&self, job: &JobRecord) {
        let Some(url) = job.callback_url.clone() else {
            return;
        };
        let body = callback_body(job);
        let (store, id) = (self.store.clone(), job.id.clone());
        tokio::spawn(async move {
            if crate::callback::deliver(&url, &body, crate::callback::FIRST_TRIES).await {
                let _ = store.set_callback_state(&id, "delivered");
            }
        });
    }

    /// One more try for each callback that was not answered, and the end of
    /// the ones older than `CALLBACK_RETRY_SECS`. Returns how many were tried.
    pub async fn retry_callbacks(&self) -> Result<usize, LaunchError> {
        let now = self.clock.now_unix() as i64;
        let expired = self
            .store
            .expire_callbacks(now - CALLBACK_RETRY_SECS)
            .map_err(store_err)?;
        if expired > 0 {
            tracing::warn!(expired, "gave up on callbacks nobody answered for an hour");
        }
        let due = self
            .store
            .pending_callbacks(now - CALLBACK_RETRY_SECS, now - CALLBACK_SETTLE_SECS)
            .map_err(store_err)?;
        for job in &due {
            let Some(url) = job.callback_url.as_deref() else {
                continue;
            };
            if crate::callback::deliver(url, &callback_body(job), 1).await {
                let _ = self.store.set_callback_state(&job.id, "delivered");
                tracing::info!(id = %job.id, "callback delivered on a later try");
            }
        }
        Ok(due.len())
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

fn resolve_timeout(requested: Option<u64>, settings: &Settings) -> Result<u64, LaunchError> {
    let timeout = requested.unwrap_or(settings.default_timeout_secs);
    if timeout == 0 {
        return Err(LaunchError::BadRequest(
            "timeout_secs must be greater than zero".into(),
        ));
    }
    if timeout > settings.max_timeout_secs {
        return Err(LaunchError::BadRequest(format!(
            "timeout_secs {timeout} is above the maximum {}",
            settings.max_timeout_secs
        )));
    }
    Ok(timeout)
}

pub(crate) fn validate_env(env: HashMap<String, String>) -> Result<Vec<String>, LaunchError> {
    if env.len() > 128 {
        return Err(LaunchError::BadRequest(
            "env accepts at most 128 variables".into(),
        ));
    }
    let mut out = Vec::with_capacity(env.len());
    for (key, value) in env {
        let ok = !key.is_empty()
            && key.len() <= 256
            && key
                .chars()
                .next()
                .is_some_and(|c| c.is_ascii_alphabetic() || c == '_')
            && key.chars().all(|c| c.is_ascii_alphanumeric() || c == '_');
        if !ok {
            return Err(LaunchError::BadRequest(format!(
                "invalid environment variable: {key}"
            )));
        }
        if value.len() > 16 * 1024 || value.contains('\0') {
            return Err(LaunchError::BadRequest(format!("invalid value for {key}")));
        }
        out.push(format!("{key}={value}"));
    }
    Ok(out)
}

pub(crate) fn validate_command(
    command: Option<Vec<String>>,
) -> Result<Option<Vec<String>>, LaunchError> {
    let Some(command) = command else {
        return Ok(None);
    };
    if command.is_empty() {
        return Ok(None);
    }
    if command.len() > 32 {
        return Err(LaunchError::BadRequest(
            "command accepts at most 32 arguments".into(),
        ));
    }
    for arg in &command {
        if arg.is_empty() || arg.len() > 4096 || arg.contains('\0') {
            return Err(LaunchError::BadRequest("invalid command argument".into()));
        }
    }
    Ok(Some(command))
}

pub(crate) fn validate_job_key(job_key: Option<String>) -> Result<Option<String>, LaunchError> {
    let Some(key) = job_key else {
        return Ok(None);
    };
    if key.is_empty()
        || key.len() > 200
        || !key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
    {
        return Err(LaunchError::BadRequest(
            "job_key must be 1-200 characters of letters, digits, '.', '_', ':' or '-'".into(),
        ));
    }
    Ok(Some(key))
}

/// The same characters as a `job_key`: a caller's id for a person or an
/// account, never the person's own data (a tax id, an e-mail).
fn validate_concurrency_key(key: Option<String>) -> Result<Option<String>, LaunchError> {
    let Some(key) = key else {
        return Ok(None);
    };
    if key.is_empty()
        || key.len() > 200
        || !key
            .chars()
            .all(|c| c.is_ascii_alphanumeric() || matches!(c, '.' | '_' | ':' | '-'))
    {
        return Err(LaunchError::BadRequest(
            "concurrency_key must be 1-200 characters of letters, digits, '.', '_', ':' or '-'"
                .into(),
        ));
    }
    Ok(Some(key))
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

fn validate_callback(callback_url: Option<String>) -> Result<Option<String>, LaunchError> {
    let Some(url) = callback_url else {
        return Ok(None);
    };
    validate_callback_url(&url).map_err(LaunchError::BadRequest)?;
    Ok(Some(url))
}

/// A request that passed every check that needs no Docker and no slot.
#[derive(Debug, Clone)]
pub struct Checked {
    pub spec: StartSpec,
    pub timeout: u64,
    pub job_key: Option<String>,
    pub callback_url: Option<String>,
    pub concurrency_key: Option<String>,
    /// The robot whose folder of files it gets.
    pub files: Option<String>,
}

/// A memory limit above what the machine commits to all its jobs.
fn never_fits(whole: Option<Committed>) -> Result<(), LaunchError> {
    match whole.filter(|c| c.needed_bytes > c.quota_bytes) {
        Some(over) => Err(LaunchError::BadRequest(format!(
            "memory {} is above the {} bytes this machine commits to all its jobs",
            over.needed_bytes, over.quota_bytes
        ))),
        None => Ok(()),
    }
}

/// The static half of admission: the image name, the allowlist, the timeout,
/// env, command, job_key, callback URL and the machine's CPU and memory
/// limits. `launch_from` and `job validate` both call it, so they agree.
/// It reads nothing but the settings and changes nothing.
pub fn check_request(
    req: LaunchRequest,
    settings: &Settings,
    source: JobSource,
) -> Result<Checked, LaunchError> {
    let skip_allowlist = source == JobSource::Poll && settings.poll_any_image;
    // Asked of this server by the holder of its token; never a task that a
    // poll brought.
    if !(source == JobSource::Push && quick(&req.image, settings)) {
        check_image(&req.image, settings, skip_allowlist)?;
    }
    let timeout = resolve_timeout(req.timeout_secs, settings)?;
    let files = match req.files {
        // Asked of this server by the holder of its token, like the light
        // image: never a task that a poll brought.
        true if source != JobSource::Push || settings.robot_files.is_none() => {
            return Err(LaunchError::Files(crate::robotfiles::Refusal::Off))
        }
        true => Some(crate::robotfiles::robot_of(&req.env).map_err(LaunchError::BadRequest)?),
        false => None,
    };
    let mut env = validate_env(req.env)?;
    let command = validate_command(req.command)?;
    let job_key = validate_job_key(req.job_key)?;
    let concurrency_key = validate_concurrency_key(req.concurrency_key)?;
    let callback_url = validate_callback(req.callback_url)?;
    if let Some(url) = &callback_url {
        // 0.4.11: the job may tell it more than how it ended. Its own
        // variable of that name stays.
        if !env.iter().any(|e| e.starts_with("CALLBACK_URL=")) {
            env.push(format!("CALLBACK_URL={url}"));
        }
    }
    let nano_cpus = limit_cpu(req.cpu, settings.max_job_cpus)?;
    let memory_bytes = limit_memory(req.memory_bytes, settings.max_job_memory)?;
    Ok(Checked {
        spec: StartSpec {
            image: req.image,
            env,
            command,
            // Set when the container starts. Pull time does not count.
            deadline_unix: 0,
            nano_cpus,
            memory_bytes,
            shm_bytes: req.shm_bytes.or_else(|| {
                settings
                    .default_job_shm
                    .map(|bytes| bytes.min(i64::MAX as u64) as i64)
            }),
            binds: Vec::new(),
        },
        timeout,
        job_key,
        callback_url,
        concurrency_key,
        files,
    })
}

/// The light image of small scripts, which needs no entry on the allowlist
/// while the server's `quick_scripts` is on (0.4.10, `src/quick.rs`).
fn quick(image: &str, settings: &Settings) -> bool {
    settings.quick_scripts && crate::quick::is(image)
}

/// Whether a push of `image` passes the allowlist, or needs none.
pub(crate) fn image_runs(image: &str, settings: &Settings) -> bool {
    quick(image, settings) || check_image(image, settings, false).is_ok()
}

/// The image's name and the allowlist: a container image's, or on a
/// Windows server (0.2.51) a script's address and the addresses and folders
/// it lists (`src/native.rs`).
fn check_image(image: &str, settings: &Settings, skip_allowlist: bool) -> Result<(), LaunchError> {
    // A script of the machine's own folder: on the list once the machine
    // named the folder, and for no source without it.
    if settings.scripts && crate::local::is(image) {
        if settings.local_scripts.is_none() {
            return Err(LaunchError::Forbidden);
        }
        return crate::local::parse(image)
            .map(|_| ())
            .map_err(LaunchError::BadRequest);
    }
    let allowed = if settings.scripts {
        let script = crate::native::parse(image).map_err(LaunchError::BadRequest)?;
        crate::native::allowed(&script, &settings.allowlist)
    } else {
        validate_image_name(image).map_err(LaunchError::BadRequest)?;
        image_allowed(image, &settings.allowlist)
    };
    if !skip_allowlist && !allowed {
        return Err(LaunchError::Forbidden);
    }
    Ok(())
}

/// A job that names no limit gets the machine's; one that names more than the
/// machine's is refused, not quietly cut, so its sender learns the limit.
fn limit_cpu(requested: Option<f64>, max: Option<f64>) -> Result<Option<i64>, LaunchError> {
    if let (Some(cpu), Some(max)) = (requested, max) {
        if cpu > max {
            return Err(LaunchError::BadRequest(format!(
                "cpu {cpu} is above this machine's limit of {max} per job"
            )));
        }
    }
    requested.or(max).map(nano_cpus).transpose()
}

/// Below this no job starts: Docker's own least, and on a Windows server
/// less than any program there needs (a small `.bat` may do with little).
const LEAST_MEMORY: i64 = if cfg!(windows) {
    1 << 20
} else {
    crate::config::MIN_JOB_MEMORY as i64
};

fn limit_memory(requested: Option<i64>, max: Option<u64>) -> Result<Option<i64>, LaunchError> {
    // "2" is 2 bytes: accepted until 0.4.12, and the job then ended as
    // `start_failed`.
    if let Some(bytes) = requested.filter(|bytes| *bytes < LEAST_MEMORY) {
        return Err(LaunchError::BadRequest(format!(
            "memory of {bytes} bytes is below the {} MiB a job needs. A size needs its unit, as in \"2g\", \"1.7g\" or \"512m\"",
            LEAST_MEMORY >> 20
        )));
    }
    if let (Some(bytes), Some(max)) = (requested, max) {
        if bytes as u64 > max {
            return Err(LaunchError::BadRequest(format!(
                "memory {bytes} is above this machine's limit of {max} bytes per job"
            )));
        }
    }
    Ok(requested.or(max.map(|max| max.min(i64::MAX as u64) as i64)))
}

fn nano_cpus(cpu: f64) -> Result<i64, LaunchError> {
    if !cpu.is_finite() || cpu <= 0.0 || cpu > 128.0 {
        return Err(LaunchError::BadRequest(
            "cpu must be a number between 0 and 128".into(),
        ));
    }
    let nano = (cpu * 1_000_000_000.0).round();
    if nano < 1.0 || nano > i64::MAX as f64 {
        return Err(LaunchError::BadRequest("cpu is invalid".into()));
    }
    Ok(nano as i64)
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
mod tests {
    use super::*;

    #[test]
    fn a_label_is_computername_cleaned_and_short() {
        let env = |v: &str| HashMap::from([("COMPUTERNAME".to_string(), v.to_string())]);
        assert_eq!(job_label(&HashMap::new()), None);
        assert_eq!(job_label(&env("  ")), None);
        assert_eq!(job_label(&env("<>")), None);
        assert_eq!(
            job_label(&env(" Robô 7 (ACME)\n")).as_deref(),
            Some("Robô 7 (ACME)")
        );
        assert_eq!(job_label(&env("a<script>b")).as_deref(), Some("ascriptb"));
        assert_eq!(
            job_label(&env(&"x".repeat(100))).map(|l| l.len()),
            Some(LABEL_MAX)
        );
    }
    use crate::clock::FakeClock;
    use crate::config::Settings;
    use crate::mock::MockRuntime;
    use std::sync::atomic::{AtomicU64, Ordering};

    fn settings(slots: usize) -> Settings {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("shutup-and-run-launch-{n}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        Settings::from_toml_and_env(
            &format!(
                r#"
                token = "test-token-value-ok"
                max_slots = {slots}
                allowlist = ["alpine", "ghcr.io/owner/selenium-worker"]
                default_timeout_secs = 30
                max_timeout_secs = 120
                history_path = '{}'
                history_days = 30
                resource_profile = "none"
                "#,
                dir.join("jobs.sqlite").display()
            ),
            &HashMap::new(),
        )
        .unwrap()
    }

    fn harness(slots: usize) -> (Arc<Launcher>, Arc<MockRuntime>, Arc<FakeClock>) {
        let mock = Arc::new(MockRuntime::new());
        let clock = Arc::new(FakeClock::new(1_700_000_000));
        let runtime: Arc<dyn Runtime> = mock.clone();
        let launcher = Launcher::with_clock(settings(slots), runtime, clock.clone()).unwrap();
        (launcher, mock, clock)
    }

    fn job(image: &str, timeout: Option<u64>) -> LaunchRequest {
        LaunchRequest {
            image: image.into(),
            env: HashMap::new(),
            timeout_secs: timeout,
            cpu: None,
            memory_bytes: None,
            shm_bytes: None,
            command: Some(vec!["sleep".into(), "30".into()]),
            job_key: None,
            callback_url: None,
            concurrency_key: None,
            files: false,
        }
    }

    fn harness_with(
        slots: usize,
        change: impl FnOnce(&mut Settings),
    ) -> (Arc<Launcher>, Arc<MockRuntime>) {
        let mock = Arc::new(MockRuntime::new());
        let runtime: Arc<dyn Runtime> = mock.clone();
        let mut settings = settings(slots);
        change(&mut settings);
        let clock = Arc::new(FakeClock::new(1_700_000_000));
        (
            Launcher::with_clock(settings, runtime, clock).unwrap(),
            mock,
        )
    }

    const MIB: u64 = 1024 * 1024;

    #[tokio::test]
    async fn every_job_gets_the_machines_limits_and_none_gets_more() {
        let limited = |s: &mut Settings| {
            s.max_job_cpus = Some(1.0);
            s.max_job_memory = Some(1024 * MIB);
            s.poll_url = Some("http://127.0.0.1:9/poll".into());
            s.poll_any_image = true;
        };
        let (launcher, mock) = harness_with(4, limited);
        // No limits asked: the machine's. A push and a polled task alike.
        launcher.launch(job("alpine", None)).await.unwrap();
        launcher
            .launch_from(job("some/other-image", None), JobSource::Poll)
            .await
            .unwrap();
        // Less than the machine's: what was asked.
        let mut small = job("alpine", None);
        small.cpu = Some(0.5);
        small.memory_bytes = Some((256 * MIB) as i64);
        launcher.launch(small).await.unwrap();
        // Exactly the machine's is allowed.
        let mut exact = job("alpine", None);
        exact.cpu = Some(1.0);
        exact.memory_bytes = Some((1024 * MIB) as i64);
        launcher.launch(exact).await.unwrap();
        launcher.settled().await;
        let mut given: Vec<(Option<i64>, Option<i64>)> = mock
            .specs()
            .await
            .iter()
            .map(|spec| (spec.nano_cpus, spec.memory_bytes))
            .collect();
        given.sort();
        let full = (Some(1_000_000_000), Some((1024 * MIB) as i64));
        assert_eq!(
            given,
            vec![
                (Some(500_000_000), Some((256 * MIB) as i64)),
                full,
                full,
                full
            ]
        );

        // More than the machine's is refused, with the limit, from either source.
        let (launcher, mock) = harness_with(4, limited);
        for source in [JobSource::Push, JobSource::Poll] {
            let mut greedy = job("alpine", None);
            greedy.cpu = Some(2.0);
            match launcher.launch_from(greedy, source).await {
                Err(LaunchError::BadRequest(msg)) => {
                    assert_eq!(msg, "cpu 2 is above this machine's limit of 1 per job")
                }
                other => panic!("{other:?}"),
            }
            let mut greedy = job("alpine", None);
            greedy.memory_bytes = Some((2048 * MIB) as i64);
            match launcher.launch_from(greedy, source).await {
                Err(LaunchError::BadRequest(msg)) => assert!(
                    msg.starts_with("memory 2147483648 is above this machine's limit of"),
                    "{msg}"
                ),
                other => panic!("{other:?}"),
            }
            let mut invalid = job("alpine", None);
            invalid.cpu = Some(0.0);
            assert!(matches!(
                launcher.launch_from(invalid, source).await,
                Err(LaunchError::BadRequest(_))
            ));
        }
        launcher.settled().await;
        assert_eq!(mock.start_count().await, 0);
        assert_eq!(launcher.counts().unwrap().started, 0);

        // Without the profile nothing is added and nothing is refused.
        let (launcher, mock) = harness_with(1, |_| {});
        let mut big = job("alpine", None);
        big.cpu = Some(8.0);
        launcher.launch(big).await.unwrap();
        launcher.settled().await;
        let spec = &mock.specs().await[0];
        assert_eq!(
            (spec.nano_cpus, spec.memory_bytes),
            (Some(8_000_000_000), None)
        );
    }

    /// Linux only: the readings come from /proc/meminfo and statvfs.
    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_machine_short_of_memory_or_disk_takes_no_job() {
        // More than any machine has free, so the real reading is always short.
        const NEVER: u64 = u64::MAX / 2;
        for (resource, change) in [
            (
                "memory",
                (|s| s.min_free_memory = NEVER) as fn(&mut Settings),
            ),
            ("disk", |s| s.min_free_disk = NEVER),
        ] {
            let (launcher, mock) = harness_with(2, change);
            let mut keyed = job("alpine", None);
            keyed.job_key = Some("k1".into());
            match launcher.launch(keyed).await {
                Err(LaunchError::LowResources(short)) => {
                    assert_eq!(short.resource, resource);
                    assert_eq!(short.needed_bytes, NEVER);
                }
                other => panic!("{resource}: {other:?}"),
            }
            launcher.settled().await;
            // Nothing was stored, the job_key included, and no slot is held.
            assert_eq!(mock.start_count().await, 0);
            assert_eq!(launcher.counts().unwrap().started, 0);
            assert_eq!(launcher.slots().await.unwrap().free, 2);
            let live = launcher.live_status().await;
            assert!(live
                .waiting_for
                .unwrap()
                .starts_with(&format!("low on {resource}")));
        }
        // A bar the machine clears lets the job in.
        let (launcher, mock) = harness_with(1, |s| {
            s.min_free_memory = 1;
            s.min_free_disk = 1;
        });
        launcher.launch(job("alpine", None)).await.unwrap();
        launcher.settled().await;
        assert_eq!(mock.start_count().await, 1);
        assert!(launcher.live_status().await.waiting_for.is_none());
    }

    async fn started(launcher: &Arc<Launcher>, request: LaunchRequest) -> String {
        let id = match launcher.launch(request).await.unwrap() {
            LaunchOutcome::Created(job) | LaunchOutcome::Existing(job) => job.id,
        };
        launcher.settled().await;
        id
    }

    #[tokio::test]
    async fn every_job_that_ran_leaves_its_output_in_a_log_file_and_the_doctor_names_it() {
        let (launcher, mock, _clock) = harness(3);
        let history = launcher.settings().history_path.clone();
        let no_docker = |_: &str| -> Result<Vec<u8>, String> { Err("no docker here".into()) };

        // Running: what it printed so far, from Docker, and no file yet.
        let running = started(&launcher, job("alpine", None)).await;
        let live = |id: &str| -> Result<Vec<u8>, String> {
            assert_eq!(id, running);
            Ok(b"step 1\nstep 2\n".to_vec())
        };
        let out = crate::jobs::logs_out(&history, Some(&running), Some(1), &live);
        assert_eq!(out.code, 0, "{}", out.json);
        assert_eq!(
            (out.json["live"].clone(), out.json["status"].clone()),
            (json!(true), json!("running"))
        );
        assert_eq!(out.text, "step 2");
        let out = crate::jobs::logs_out(&history, Some(&running), None, &no_docker);
        assert_eq!(out.json["code"], "JOB_LOG_MISSING");
        assert!(out.text.contains("no docker here"), "{}", out.text);
        assert!(launcher.stop(&running).await.unwrap());

        let ok = started(&launcher, job("alpine", None)).await;
        mock.set_output(&ok, "hello from the job\n").await;
        mock.stop(&ok, 0).await;
        launcher.on_exit(&ok, 0).await;
        let saved = crate::joblogs::path(&history, &ok);
        assert_eq!(
            std::fs::read_to_string(&saved).unwrap(),
            "hello from the job\n"
        );
        assert!(crate::cli::last_job_check(&history).is_none());

        let bad = started(&launcher, job("alpine", None)).await;
        mock.set_output(&bad, "step 1\nTraceback: boom\n").await;
        mock.stop(&bad, 3).await;
        launcher.on_exit(&bad, 3).await;
        // By the start of its id, and --last, with --tail.
        let out = crate::jobs::logs_out(&history, Some(&bad[..8]), None, &no_docker);
        assert_eq!(out.code, 0, "{}", out.json);
        assert_eq!(out.json["status"], "failed");
        assert_eq!(out.json["exit_code"], 3);
        assert!(out.text.contains("Traceback: boom"));
        let last = crate::jobs::logs_out(&history, None, Some(1), &no_docker);
        assert_eq!(last.json["id"], bad.as_str());
        assert_eq!(last.text, "Traceback: boom");
        // `jobs --json` says where, and the doctor which command reads it.
        let listed = crate::jobs::jobs_out(&history, 5);
        assert_eq!(
            listed.json["jobs"][0]["log"]["command"],
            format!("shutup-and-run jobs logs {bad}")
        );
        assert!(listed
            .text
            .contains(&format!("log: shutup-and-run jobs logs {bad}")));
        let check = crate::cli::last_job_check(&history).unwrap();
        assert!(check.soft && !check.ok);
        assert_eq!(check.code(), "LAST_JOB_FAILED");
        assert_eq!(
            check.hint(),
            format!("Read what it printed: `shutup-and-run jobs logs {bad}`.")
        );

        // A person's stop and a timeout keep theirs too.
        let stopped = started(&launcher, job("alpine", None)).await;
        assert!(launcher.stop(&stopped).await.unwrap());
        assert!(crate::joblogs::info(&history, &stopped).is_some());

        // Not there: an unknown id, a job that never started a container.
        let unknown = crate::jobs::logs_out(&history, Some("nope"), None, &no_docker);
        assert_eq!(
            (unknown.code, unknown.json["code"].as_str()),
            (1, Some("JOB_NOT_FOUND"))
        );
        mock.fail_start(true).await;
        let never = started(&launcher, job("alpine", None)).await;
        mock.fail_start(false).await;
        let missing = crate::jobs::logs_out(&history, Some(&never), None, &no_docker);
        assert_eq!(missing.json["code"], "JOB_LOG_MISSING");
        assert!(missing.text.contains("never started"));
        assert_eq!(
            crate::cli::last_job_check(&history).unwrap().code(),
            "LAST_JOB_FAILED_NO_LOG"
        );

        // A log that cannot be written is a warning, not a failed worker.
        std::fs::remove_dir_all(crate::joblogs::dir(&history)).unwrap();
        std::fs::write(crate::joblogs::dir(&history), b"in the way").unwrap();
        let unlucky = started(&launcher, job("alpine", None)).await;
        mock.stop(&unlucky, 0).await;
        launcher.on_exit(&unlucky, 0).await;
        assert_eq!(
            ended(&launcher, &unlucky).await,
            (Some(crate::REASON_EXITED.into()), Some(0))
        );
        started(&launcher, job("alpine", None)).await;
    }

    async fn ended(launcher: &Launcher, id: &str) -> (Option<String>, Option<i64>) {
        let job = launcher.job(id, false).await.unwrap().unwrap();
        (job.reason, job.exit_code)
    }

    #[tokio::test]
    async fn a_job_that_ended_while_nobody_watched_is_interrupted() {
        let (launcher, mock, _) = harness(4);
        let mut ids = Vec::new();
        for _ in 0..4 {
            ids.push(started(&launcher, job("alpine", None)).await);
        }
        // The worker comes back after the PC was shut down under three jobs.
        mock.vanish(&ids[0]).await;
        mock.stop_unseen(&ids[1], 255).await;
        mock.stop_unseen(&ids[2], 0).await;
        launcher.reconcile().await;
        let interrupted = Some(REASON_INTERRUPTED.to_string());
        let exited = Some(REASON_EXITED.to_string());
        assert_eq!(ended(&launcher, &ids[0]).await, (interrupted.clone(), None));
        assert_eq!(ended(&launcher, &ids[1]).await, (interrupted, Some(255)));
        // It finished well while the worker was away: that is what it is.
        assert_eq!(ended(&launcher, &ids[2]).await, (exited.clone(), Some(0)));
        // The fourth still runs, and nothing was started again.
        assert_eq!(ended(&launcher, &ids[3]).await, (None, None));
        assert_eq!(mock.start_count().await, 4);
        // A non-zero exit the worker saw is a job that failed, as before.
        launcher.on_exit(&ids[3], 255).await;
        assert_eq!(ended(&launcher, &ids[3]).await, (exited, Some(255)));
        // A second pass finds nothing to end twice.
        launcher.reconcile().await;
        assert_eq!(launcher.delivery().interrupted, 2);
        assert_eq!(launcher.counts().unwrap().finished, 4);
    }

    #[tokio::test]
    async fn an_interruption_reaches_the_callback_and_a_refused_callback_is_tried_again() {
        use std::sync::Mutex as StdMutex;
        // A receiver that is down for the first three requests.
        let seen: Arc<StdMutex<Vec<Value>>> = Arc::new(StdMutex::new(Vec::new()));
        let hits = seen.clone();
        let app = axum::Router::new().route(
            "/callback",
            axum::routing::post(move |axum::Json(body): axum::Json<Value>| {
                let hits = hits.clone();
                async move {
                    let mut hits = hits.lock().unwrap();
                    hits.push(body);
                    if hits.len() <= 3 {
                        axum::http::StatusCode::SERVICE_UNAVAILABLE
                    } else {
                        axum::http::StatusCode::NO_CONTENT
                    }
                }
            }),
        );
        let listener = tokio::net::TcpListener::bind("127.0.0.1:0").await.unwrap();
        let url = format!("http://{}/callback", listener.local_addr().unwrap());
        tokio::spawn(async move { axum::serve(listener, app).await.unwrap() });
        let wait_for = |count: usize| {
            let seen = seen.clone();
            async move {
                for _ in 0..500 {
                    if seen.lock().unwrap().len() >= count {
                        return;
                    }
                    tokio::time::sleep(std::time::Duration::from_millis(10)).await;
                }
                panic!("{count} callbacks never came");
            }
        };

        let (launcher, mock, clock) = harness(2);
        let mut request = job("alpine", None);
        request.job_key = Some("case-0001".into());
        request.callback_url = Some(url);
        let id = started(&launcher, request).await;
        mock.vanish(&id).await;
        clock.set(1_700_000_100);
        launcher.reconcile().await;
        wait_for(3).await;
        let body = seen.lock().unwrap()[0].clone();
        assert_eq!(body["id"], id.as_str());
        assert_eq!(body["job_key"], "case-0001");
        assert_eq!(body["status"], "exited");
        assert_eq!(body["reason"], "interrupted");
        assert!(body["exit_code"].is_null());
        // Nobody answered, and the page says so.
        tokio::time::sleep(std::time::Duration::from_millis(50)).await;
        let waiting = launcher.delivery();
        assert_eq!(
            (
                waiting.interrupted,
                waiting.interrupted_unnotified,
                waiting.pending,
                waiting.failed
            ),
            (1, 1, 1, 0)
        );
        // Not while the first tries may still be running.
        assert_eq!(launcher.retry_callbacks().await.unwrap(), 0);
        clock.set(1_700_000_100 + 31);
        assert_eq!(launcher.retry_callbacks().await.unwrap(), 1);
        assert_eq!(seen.lock().unwrap().len(), 4);
        assert_eq!(seen.lock().unwrap()[3], body);
        let done = launcher.delivery();
        assert_eq!(
            (done.interrupted, done.interrupted_unnotified, done.pending),
            (1, 0, 0)
        );
        // Answered once, it is not sent again, and the job was not run again.
        assert_eq!(launcher.retry_callbacks().await.unwrap(), 0);
        assert_eq!(seen.lock().unwrap().len(), 4);
        assert_eq!(mock.start_count().await, 1);

        // A receiver that never answers: an hour of tries, then given up.
        let mut request = job("alpine", None);
        request.callback_url = Some("http://127.0.0.1:9/nobody".into());
        let lost = started(&launcher, request).await;
        launcher.on_exit(&lost, 0).await;
        clock.set(1_700_000_131 + CALLBACK_RETRY_SECS as u64 + 1);
        assert_eq!(launcher.retry_callbacks().await.unwrap(), 0);
        let gave_up = launcher.delivery();
        assert_eq!((gave_up.pending, gave_up.failed), (0, 1));
        // A job without a callback URL is only recorded.
        let quiet = started(&launcher, job("alpine", None)).await;
        mock.vanish(&quiet).await;
        launcher.reconcile().await;
        let last = launcher.delivery();
        assert_eq!(
            (last.interrupted, last.interrupted_unnotified, last.pending),
            (2, 0, 0)
        );
    }

    #[tokio::test]
    async fn a_pc_in_use_makes_a_new_job_wait_and_an_unknown_idle_time_does_not() {
        use crate::host::Feed;
        let idle = |secs| {
            Some(Feed {
                idle_secs: Some(secs),
                ..Feed::default()
            })
        };
        assert_eq!(user_active(0, idle(0)), None);
        assert_eq!(user_active(300, None), None);
        assert_eq!(user_active(300, Some(Feed::default())), None);
        assert_eq!(user_active(300, idle(300)), None);
        assert_eq!(
            user_active(300, idle(299)),
            Some(UserActive {
                idle_secs: 299,
                needed_secs: 300
            })
        );

        // The only test that sets the feed and a launcher that reads it.
        let (launcher, mock) = harness_with(2, |s| s.min_idle_secs = 300);
        crate::host::note(idle(1000).unwrap());
        let first = started(&launcher, job("alpine", None)).await;
        // The person comes back: the running job stays, a new one waits.
        crate::host::note(idle(2).unwrap());
        match launcher.launch(job("alpine", None)).await {
            Err(LaunchError::UserActive(active)) => assert_eq!(active.idle_secs, 2),
            other => panic!("{other:?}"),
        }
        assert_eq!(mock.start_count().await, 1);
        assert_eq!(mock.killed().await, Vec::<String>::new());
        assert_eq!(ended(&launcher, &first).await, (None, None));
        let live = launcher.live_status().await;
        assert_eq!(
            live.waiting_for.as_deref(),
            Some("the PC is in use: idle for 2s, 300s needed")
        );
        assert!(live.computer.user_active);
        crate::host::note(idle(300).unwrap());
        started(&launcher, job("alpine", None)).await;
        assert_eq!(mock.start_count().await, 2);
    }

    fn with_certificate(s: &mut Settings) {
        let base = s.history_path.parent().unwrap().to_path_buf();
        s.certificate_dir = base.join("certificate");
        s.secrets_dir = base.join("secrets");
        crate::certificate::import(&s.certificate_dir, b"not-a-real-pfx", "the-password").unwrap();
        s.certificate_enabled = true;
    }

    #[tokio::test]
    async fn a_job_knows_its_callback_url_unless_it_has_its_own() {
        let (launcher, mock) = harness_with(3, |_| {});
        let url = "https://n8n.example.com/end?run=1";
        let asked = |mine: Option<&str>, url: Option<&str>| {
            let mut req = job("alpine", None);
            req.callback_url = url.map(String::from);
            if let Some(mine) = mine {
                req.env.insert("CALLBACK_URL".into(), mine.into());
            }
            req
        };
        for req in [
            asked(None, Some(url)),
            asked(Some("mine"), Some(url)),
            asked(None, None),
        ] {
            launcher.launch(req).await.unwrap();
        }
        launcher.settled().await;
        let mut envs: Vec<Vec<String>> = mock.specs().await.into_iter().map(|s| s.env).collect();
        envs.sort();
        assert_eq!(
            envs,
            [
                vec![],
                vec![format!("CALLBACK_URL={url}")],
                vec!["CALLBACK_URL=mine".to_string()],
            ]
        );
    }

    #[tokio::test]
    async fn every_container_gets_the_certificate_when_passthrough_is_on_and_none_when_off() {
        // Off, the default: nothing is mounted and a job's env is its own.
        let (launcher, mock) = harness_with(1, |_| {});
        assert!(!launcher.settings().certificate_enabled);
        let mut plain = job("alpine", None);
        plain
            .env
            .insert("SHUTUP_AND_RUN_CERT_PATH".into(), "/mine".into());
        launcher.launch(plain).await.unwrap();
        launcher.settled().await;
        let spec = &mock.specs().await[0];
        assert!(spec.binds.is_empty());
        assert_eq!(spec.env, vec!["SHUTUP_AND_RUN_CERT_PATH=/mine"]);

        // On: two jobs at once, each with its own read-only copies.
        let (launcher, mock) = harness_with(2, with_certificate);
        let secrets = launcher.settings().secrets_dir.clone();
        let mut sneaky = job("alpine", None);
        sneaky
            .env
            .insert("SHUTUP_AND_RUN_CERT_PATH".into(), "/etc/shadow".into());
        sneaky
            .env
            .insert("SHUTUP_AND_RUN_CERT_PASSWORD_FILE".into(), "/x".into());
        sneaky.env.insert("JOB".into(), "a".into());
        let first = match launcher.launch(sneaky).await.unwrap() {
            LaunchOutcome::Created(job) => job.id,
            other => panic!("{other:?}"),
        };
        let second = match launcher.launch(job("alpine", None)).await.unwrap() {
            LaunchOutcome::Created(job) => job.id,
            other => panic!("{other:?}"),
        };
        launcher.settled().await;
        for spec in mock.specs().await {
            assert_eq!(spec.binds.len(), 2);
            assert!(spec.binds[0].ends_with(":/run/shutup-and-run/certificate/client.pfx:ro"));
            assert!(spec.binds[1].ends_with(":/run/shutup-and-run/secrets/certificate-password:ro"));
            // The paths are the machine's, whatever the job said. The password is in no variable.
            assert!(spec.env.contains(
                &"SHUTUP_AND_RUN_CERT_PATH=/run/shutup-and-run/certificate/client.pfx".to_string()
            ));
            assert!(spec.env.contains(
                &"SHUTUP_AND_RUN_CERT_PASSWORD_FILE=/run/shutup-and-run/secrets/certificate-password"
                    .to_string()
            ));
            assert!(!spec
                .env
                .iter()
                .any(|e| e.contains("/etc/shadow") || e.ends_with("=/x")));
            assert!(!spec.env.iter().any(|e| e.contains("the-password")));
        }
        for id in [&first, &second] {
            assert_eq!(
                std::fs::read_to_string(secrets.join(id).join("certificate-password")).unwrap(),
                "the-password"
            );
        }
        // A job that ends, here by its timeout, takes its copies with it.
        // The other job's stay, and the stored job never held the password.
        launcher.on_exit(&first, 0).await;
        assert!(!secrets.join(&first).exists());
        assert!(secrets.join(&second).exists());
        let stored = format!("{:?}", launcher.job(&first, true).await.unwrap().unwrap());
        assert!(!stored.contains("the-password") && !stored.contains("certificate"));
        assert!(
            !callback_body(&launcher.job(&first, false).await.unwrap().unwrap())
                .to_string()
                .contains("password")
        );
        // After a restart, copies of jobs that are gone are swept.
        std::fs::create_dir_all(secrets.join("0123456789abcdef0123456789abcdef")).unwrap();
        launcher.reconcile().await;
        assert!(!secrets.join("0123456789abcdef0123456789abcdef").exists());
        assert!(secrets.join(&second).exists());

        // A start that fails leaves nothing behind either.
        let (launcher, mock) = harness_with(1, with_certificate);
        mock.fail_start(true).await;
        launcher.launch(job("alpine", None)).await.unwrap();
        launcher.settled().await;
        assert_eq!(
            std::fs::read_dir(&launcher.settings().secrets_dir)
                .unwrap()
                .count(),
            0
        );

        // On, but the certificate is gone: the job fails rather than run without it.
        let (launcher, mock) = harness_with(1, |s| {
            with_certificate(s);
            crate::certificate::forget(&s.certificate_dir).unwrap();
        });
        launcher.launch(job("alpine", None)).await.unwrap();
        launcher.settled().await;
        assert_eq!(mock.start_count().await, 0);
        let failed = launcher.last_job().unwrap().unwrap();
        assert_eq!(failed.reason.as_deref(), Some(REASON_START_FAILED));
    }

    #[tokio::test]
    async fn only_a_poll_task_skips_the_allowlist_and_only_when_configured() {
        let mock = Arc::new(MockRuntime::new());
        let runtime: Arc<dyn Runtime> = mock.clone();
        let mut settings = settings(2);
        settings.poll_url = Some("http://127.0.0.1:9/poll".into());

        // Default: the allowlist applies to both sources.
        let launcher = Launcher::new(settings.clone(), runtime.clone()).unwrap();
        for source in [JobSource::Push, JobSource::Poll] {
            let err = launcher
                .launch_from(job("redis:7", None), source)
                .await
                .unwrap_err();
            assert!(matches!(err, LaunchError::Forbidden), "{source:?}: {err}");
        }

        // poll_any_image: the poll task runs, the pushed job is still refused,
        // and the image name is still checked.
        settings.poll_any_image = true;
        let launcher = Launcher::new(settings, runtime).unwrap();
        let err = launcher
            .launch_from(job("redis:7", None), JobSource::Push)
            .await
            .unwrap_err();
        assert!(matches!(err, LaunchError::Forbidden));
        let err = launcher
            .launch_from(job("Bad Image", None), JobSource::Poll)
            .await
            .unwrap_err();
        assert!(matches!(err, LaunchError::BadRequest(_)));
        assert!(matches!(
            launcher
                .launch_from(job("redis:7", None), JobSource::Poll)
                .await
                .unwrap(),
            LaunchOutcome::Created(_)
        ));
        launcher.settled().await;
        assert_eq!(mock.start_count().await, 1);
    }

    #[tokio::test]
    async fn preseeded_containers_count_as_slots() {
        let (launcher, mock, _) = harness(2);
        mock.seed_running("aa11", 1_700_000_100).await;
        mock.seed_running("bb22", 1_700_000_100).await;
        let err = launcher.launch(job("alpine", None)).await.unwrap_err();
        assert!(matches!(
            err,
            LaunchError::NoSlots {
                used: 2,
                total: 2,
                ..
            }
        ));
        assert_eq!(mock.start_count().await, 0);
    }

    #[tokio::test]
    async fn a_job_that_answers_sigterm_during_the_grace_still_reads_as_killed() {
        let (launcher, mock, _clock) = harness(2);
        // Its time ran out: the reaper marked it and sent SIGTERM, and the
        // job exited 0 by itself before SIGKILL; the die event comes first.
        let late = started(&launcher, job("alpine", Some(10))).await;
        launcher.timeouts.lock().await.insert(late.clone());
        mock.stop(&late, 0).await;
        launcher.on_exit(&late, 0).await;
        let row = launcher.job(&late, false).await.unwrap().unwrap();
        assert_eq!(
            (row.reason.as_deref(), row.exit_code),
            (Some(REASON_TIMEOUT), Some(137))
        );
        // Stopped on a person's word, it answered SIGTERM with 143.
        let asked = started(&launcher, job("alpine", None)).await;
        launcher.stops.lock().await.insert(asked.clone());
        mock.stop(&asked, 143).await;
        launcher.on_exit(&asked, 143).await;
        let row = launcher.job(&asked, false).await.unwrap().unwrap();
        assert_eq!(
            (row.reason.as_deref(), row.exit_code),
            (Some(REASON_LAUNCHER), Some(137))
        );
    }

    #[tokio::test]
    async fn timeout_kills_and_history_survives_a_new_process() {
        let (launcher, mock, clock) = harness(1);
        let LaunchOutcome::Created(created) =
            launcher.launch(job("alpine", Some(10))).await.unwrap()
        else {
            panic!("expected a new job");
        };
        launcher.settled().await;
        let id = created.id;
        clock.set(1_700_000_009);
        assert!(launcher.reap_once().await.unwrap().is_empty());
        let running = launcher.job(&id, false).await.unwrap().unwrap();
        assert_eq!(running.status(), "running");

        clock.set(1_700_000_010);
        assert_eq!(launcher.reap_once().await.unwrap(), vec![id.clone()]);
        assert_eq!(mock.killed().await, vec![id.clone()]);
        let finished = launcher.job(&id, true).await.unwrap().unwrap();
        assert_eq!(finished.reason.as_deref(), Some(REASON_TIMEOUT));
        assert_eq!(finished.exit_code, Some(137));
        assert!(finished.logs.unwrap().contains("log "));

        let path = launcher.settings().history_path.clone();
        let clock2 = Arc::new(FakeClock::new(1_700_000_011));
        let empty = Arc::new(MockRuntime::new());
        let runtime: Arc<dyn Runtime> = empty.clone();
        let mut settings = settings(1);
        settings.history_path = path;
        settings.token = launcher.settings().token.clone();
        let restarted = Launcher::with_clock(settings, runtime, clock2).unwrap();
        let again = restarted.job(&id, true).await.unwrap().unwrap();
        assert_eq!(again.reason.as_deref(), Some(REASON_TIMEOUT));
        assert_eq!(again.exit_code, Some(137));
    }

    #[tokio::test]
    async fn a_running_job_is_visible_from_a_new_process() {
        let (launcher, mock, clock) = harness(1);
        let LaunchOutcome::Created(created) = launcher.launch(job("alpine", None)).await.unwrap()
        else {
            panic!("created");
        };
        launcher.settled().await;
        let path = launcher.settings().history_path.clone();
        let runtime: Arc<dyn Runtime> = mock.clone();
        let mut restarted_settings = settings(1);
        restarted_settings.history_path = path;
        let restarted = Launcher::with_clock(restarted_settings, runtime, clock).unwrap();
        let view = restarted.job(&created.id, false).await.unwrap().unwrap();
        assert_eq!(view.status(), "running");
        assert_eq!(view.id, created.id);
    }

    #[tokio::test]
    async fn start_failure_is_recorded_and_the_key_is_not_retried() {
        let (launcher, mock, _) = harness(1);
        mock.fail_start(true).await;
        let mut req = job("alpine", None);
        req.job_key = Some("once".into());
        // The answer is still 202. The failure shows on the job afterwards.
        let LaunchOutcome::Created(created) = launcher.launch(req.clone()).await.unwrap() else {
            panic!("expected a new job");
        };
        let id = created.id;
        launcher.settled().await;
        assert_eq!(launcher.slots().await.unwrap().used, 0);
        let LaunchOutcome::Existing(existing) = launcher.launch(req).await.unwrap() else {
            panic!("retry should see the failed row");
        };
        assert_eq!(existing.logs.as_deref(), Some("failed to start container"));
        assert_eq!(existing.id, id);
        assert_eq!(existing.reason.as_deref(), Some(REASON_START_FAILED));
        assert_eq!(mock.start_count().await, 0);
    }

    #[tokio::test]
    async fn a_job_holds_its_slot_while_the_image_is_pulled() {
        let (launcher, mock, _) = harness(1);
        let LaunchOutcome::Created(created) = launcher.launch(job("alpine", None)).await.unwrap()
        else {
            panic!("created");
        };
        // Nothing has started yet, and the slot is already taken.
        assert_eq!(mock.start_count().await, 0);
        assert_eq!(launcher.slots().await.unwrap().used, 1);
        let err = launcher.launch(job("alpine", None)).await.unwrap_err();
        assert!(matches!(
            err,
            LaunchError::NoSlots {
                used: 1,
                total: 1,
                ..
            }
        ));
        let view = launcher.job(&created.id, true).await.unwrap().unwrap();
        assert_eq!(view.status(), "running");
        launcher.settled().await;
        assert_eq!(mock.start_count().await, 1);
        assert_eq!(launcher.slots().await.unwrap().used, 1);
        assert_eq!(mock.running_ids().await, vec![created.id]);
    }

    #[tokio::test]
    async fn same_job_key_does_not_start_twice() {
        let (launcher, mock, _) = harness(2);
        let mut first = job("alpine", None);
        first.job_key = Some("run-1".into());
        let second = first.clone();
        let LaunchOutcome::Created(created) = launcher.launch(first).await.unwrap() else {
            panic!("created");
        };
        launcher.settled().await;
        let LaunchOutcome::Existing(existing) = launcher.launch(second).await.unwrap() else {
            panic!("existing");
        };
        assert_eq!(created.id, existing.id);
        assert_eq!(mock.start_count().await, 1);
    }

    #[tokio::test]
    async fn drain_rejects_before_a_container_starts() {
        let (launcher, mock, _) = harness(1);
        launcher.set_draining(true).unwrap();
        let err = launcher.launch(job("alpine", None)).await.unwrap_err();
        assert!(matches!(err, LaunchError::Draining));
        assert_eq!(mock.start_count().await, 0);
        assert!(launcher.slots().await.unwrap().draining);
        launcher.set_draining(false).unwrap();
        assert!(launcher.launch(job("alpine", None)).await.is_ok());
        launcher.settled().await;
    }

    #[tokio::test]
    async fn a_pause_for_a_while_ends_by_itself() {
        let (launcher, _, clock) = harness(1);
        let until = launcher.pause_for(3600).unwrap();
        assert_eq!(until, 1_700_000_000 + 3600);
        assert!(launcher.draining().unwrap());
        assert_eq!(launcher.paused_until(), Some(until));
        let err = launcher.launch(job("alpine", None)).await.unwrap_err();
        assert!(matches!(err, LaunchError::Draining));
        clock.set(1_700_000_000 + 3600);
        assert!(!launcher.draining().unwrap());
        assert_eq!(launcher.paused_until(), None);
        assert!(launcher.launch(job("alpine", None)).await.is_ok());
        launcher.settled().await;
        // A pause until someone resumes has no end.
        launcher.set_draining(true).unwrap();
        assert!(launcher.draining().unwrap());
        assert_eq!(launcher.paused_until(), None);
    }

    #[tokio::test]
    async fn purge_uses_the_configured_window() {
        let (launcher, _, clock) = harness(1);
        let LaunchOutcome::Created(created) =
            launcher.launch(job("alpine", Some(10))).await.unwrap()
        else {
            panic!("created");
        };
        launcher.settled().await;
        clock.set(1_700_000_000 + 10);
        launcher.reap_once().await.unwrap();
        clock.set(1_700_000_000 + 10 + 31 * 86_400);
        assert_eq!(launcher.purge_once().unwrap(), 1);
        assert!(launcher.job(&created.id, false).await.unwrap().is_none());
    }

    // ----- safety of the computer's owner (shared-pc profile) -----

    use crate::safety::{Admission, Level, Readings};

    const GIB: u64 = 1024 * MIB;
    const T0: u64 = 1_700_000_000;

    /// A shared PC, with the memory and disk waits off unless a test sets them.
    fn shared(slots: usize) -> (Arc<Launcher>, Arc<MockRuntime>, Arc<FakeClock>) {
        let mock = Arc::new(MockRuntime::new());
        let runtime: Arc<dyn Runtime> = mock.clone();
        let mut settings = settings(slots);
        settings.shared_pc = true;
        let clock = Arc::new(FakeClock::new(T0));
        let launcher = Launcher::with_clock(settings, runtime, clock.clone()).unwrap();
        (launcher, mock, clock)
    }

    #[tokio::test]
    async fn memory_says_what_to_free_counts_the_wait_and_remembers_the_hour() {
        let (launcher, _, clock) = shared(2);
        launcher.set_readings(with_memory(GIB));
        let live = launcher.live_status().await;
        let need = live.memory.need.unwrap();
        assert_eq!(need.place, "machine");
        assert_eq!(need.to_free_bytes, 16 * GIB / 100 * 15 - GIB);
        assert_eq!(live.memory.waiting_since, Some(T0 as i64));
        assert_eq!(live.memory.waited_today_secs, 0);
        clock.set(T0 + 90);
        let live = launcher.live_status().await;
        assert_eq!(live.memory.waited_today_secs, 90);
        assert_eq!(live.memory.waited_week_secs, 90);
        // The hour ran short and is said; with one hour read, no lend_hours
        // is offered yet (`memory::MIN_SAMPLED_HOURS`).
        let hours = live.memory.short_hours.unwrap();
        assert_eq!(hours.suggested_lend_hours, None);

        launcher.set_readings(Readings::healthy());
        clock.set(T0 + 100);
        let live = launcher.live_status().await;
        assert_eq!(live.memory.need, None);
        assert_eq!(live.memory.waiting_since, None);
        assert_eq!(live.memory.waited_today_secs, 100);
        // Counted once, however often the status is read.
        assert_eq!(launcher.live_status().await.memory.waited_today_secs, 100);

        // A paused worker is not waiting for memory.
        launcher.set_readings(with_memory(GIB));
        launcher.set_draining(true).unwrap();
        clock.set(T0 + 200);
        assert_eq!(launcher.live_status().await.memory.waiting_since, None);
    }

    fn with_memory(available: u64) -> Readings {
        let mut readings = Readings::healthy();
        readings.inner.memory_available = Some(available);
        readings
    }

    /// The 2 vCPU, 5 GB Windows PC of the manual test, with room left.
    fn small_windows_pc() -> Readings {
        Readings {
            windows: true,
            inner: crate::safety::Inner {
                cpus: Some(2),
                memory_total: Some(2 * GIB),
                memory_available: Some(GIB + GIB / 2),
                disk_free: Some(50 * GIB),
                load1: Some(0.1),
            },
            host: Some(crate::host::Feed {
                idle_secs: Some(900),
                memory_total: Some(5 * GIB),
                memory_available: Some(2 * GIB),
                cpus: Some(2),
                cpu_busy_percent: Some(8),
                disk_available: Some(40 * GIB),
                ..Default::default()
            }),
        }
    }

    async fn refused(launcher: &Arc<Launcher>, source: JobSource) -> LaunchError {
        let err = launcher
            .launch_from(job("alpine", None), source)
            .await
            .unwrap_err();
        launcher.settled().await;
        err
    }

    #[tokio::test]
    async fn a_healthy_shared_pc_starts_jobs_and_asks_nobody() {
        let (launcher, mock, _) = shared(2);
        let report = launcher.safety();
        assert!(report.applies);
        assert_eq!(
            (report.level, report.admission),
            (Level::Healthy, Admission::Open)
        );
        started(&launcher, job("alpine", None)).await;
        assert_eq!(mock.start_count().await, 1);
        let live = launcher.live_status().await;
        assert!(live.waiting_for.is_none());
        assert!(live.safety.incidents.is_empty());
    }

    #[tokio::test]
    async fn a_dedicated_server_is_not_assessed_whatever_its_readings() {
        let (launcher, mock, _) = harness(1);
        launcher.set_readings(Readings::default());
        assert!(!launcher.safety().applies);
        started(&launcher, job("alpine", None)).await;
        assert_eq!(mock.start_count().await, 1);
    }

    #[tokio::test]
    async fn critical_memory_blocks_every_path_stores_nothing_and_recovers_past_the_line() {
        let (launcher, mock, _) = shared(2);
        launcher.set_readings(with_memory(GIB));
        for source in [JobSource::Push, JobSource::Poll] {
            match refused(&launcher, source).await {
                LaunchError::SafetyBlocked(found) => {
                    assert_eq!(found[0].code, crate::safety::MEMORY_CRITICAL)
                }
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(mock.start_count().await, 0);
        assert_eq!(launcher.counts().unwrap().started, 0);
        assert_eq!(launcher.slots().await.unwrap().free, 2);
        let live = launcher.live_status().await;
        assert!(live
            .waiting_for
            .as_deref()
            .unwrap()
            .starts_with("blocked to protect this computer: SAFETY_MEMORY_CRITICAL"));
        // Seen once by the status loop: one incident, however often it looks.
        launcher.live_status().await;
        let kinds = |live: &crate::status::Live| -> Vec<String> {
            live.safety
                .incidents
                .iter()
                .map(|i| i.kind.clone())
                .collect()
        };
        assert_eq!(kinds(&launcher.live_status().await), vec!["blocked"]);

        // Better, and not yet past the recovery line (2.4 GiB of 16): held.
        launcher.set_readings(with_memory(2 * GIB));
        assert!(matches!(
            refused(&launcher, JobSource::Push).await,
            LaunchError::SafetyBlocked(_)
        ));
        launcher.set_readings(with_memory(8 * GIB));
        started(&launcher, job("alpine", None)).await;
        assert_eq!(mock.start_count().await, 1);
        assert_eq!(
            kinds(&launcher.live_status().await),
            vec!["recovered", "blocked"]
        );
    }

    #[tokio::test]
    async fn saturated_cpu_a_full_disk_and_missing_readings_each_block() {
        type Break = fn(&mut Readings);
        let cases: Vec<(&str, Break)> = vec![
            (crate::safety::CPU_CRITICAL, |r| r.inner.load1 = Some(40.0)),
            (crate::safety::DISK_CRITICAL, |r| {
                r.inner.disk_free = Some(GIB)
            }),
            (crate::safety::TELEMETRY_MISSING, |r| {
                r.inner.memory_available = None
            }),
            (crate::safety::TELEMETRY_MISSING, |r| r.inner.load1 = None),
            (crate::safety::TELEMETRY_MISSING, |r| {
                r.inner.disk_free = None
            }),
        ];
        for (code, change) in cases {
            let (launcher, mock, _) = shared(1);
            let mut readings = Readings::healthy();
            change(&mut readings);
            launcher.set_readings(readings);
            match refused(&launcher, JobSource::Push).await {
                LaunchError::SafetyBlocked(found) => assert_eq!(found[0].code, code),
                other => panic!("{code}: {other:?}"),
            }
            assert_eq!(mock.start_count().await, 0, "{code}");
            // The same machine, fine again, takes the job.
            launcher.set_readings(Readings::healthy());
            started(&launcher, job("alpine", None)).await;
            assert_eq!(mock.start_count().await, 1, "{code}");
        }
    }

    #[tokio::test]
    async fn a_job_needs_its_own_memory_free_not_only_the_usual() {
        let (launcher, mock, _) = shared(2);
        // The usual need is 1 GiB; 3 GiB are free of 16.
        let mut readings = with_memory(3 * GIB + 300 * MIB);
        readings.inner.memory_total = Some(16 * GIB);
        launcher.set_readings(readings);
        let mut big = job("alpine", None);
        big.memory_bytes = Some((4 * GIB) as i64);
        // With the wait off nothing is compared.
        started(&launcher, big.clone()).await;
        assert_eq!(mock.start_count().await, 1);

        let mock = Arc::new(MockRuntime::new());
        let runtime: Arc<dyn Runtime> = mock.clone();
        let mut cfg = settings(2);
        cfg.shared_pc = true;
        cfg.min_free_memory = GIB;
        let launcher = Launcher::with_clock(cfg, runtime, Arc::new(FakeClock::new(T0))).unwrap();
        // 20% of 16 GiB is 3.2: above the warning line, under the job's 4 GiB.
        let mut readings = with_memory(3 * GIB + 300 * MIB);
        readings.inner.memory_total = Some(16 * GIB);
        launcher.set_readings(readings);
        match launcher.launch(big).await {
            Err(LaunchError::LowResources(short)) => {
                assert_eq!((short.resource, short.needed_bytes), ("memory", 4 * GIB))
            }
            other => panic!("{other:?}"),
        }
        // A job of the usual size still fits.
        started(&launcher, job("alpine", None)).await;
        assert_eq!(mock.start_count().await, 1);
    }

    /// A shared PC of 8 GiB (on Windows, the WSL2 VM), 1 GiB kept for its
    /// owner: its jobs may commit 7 GiB together.
    fn eight_gib(max_job_memory: Option<u64>) -> (Arc<Launcher>, Arc<MockRuntime>) {
        let mock = Arc::new(MockRuntime::new());
        let runtime: Arc<dyn Runtime> = mock.clone();
        let mut cfg = settings(3);
        cfg.shared_pc = true;
        cfg.min_free_memory = GIB;
        cfg.max_job_memory = max_job_memory;
        let launcher = Launcher::with_clock(cfg, runtime, Arc::new(FakeClock::new(T0))).unwrap();
        launcher.set_readings(eight_gib_free(7 * GIB + GIB / 2));
        (launcher, mock)
    }

    fn eight_gib_free(available: u64) -> Readings {
        let mut readings = with_memory(available);
        readings.inner.memory_total = Some(8 * GIB);
        readings
    }

    fn asking(memory: u64) -> LaunchRequest {
        let mut request = job("alpine", None);
        request.memory_bytes = Some(memory as i64);
        request
    }

    #[tokio::test]
    async fn two_jobs_that_each_fit_the_machine_wait_when_their_limits_together_do_not() {
        let (launcher, mock) = eight_gib(Some(4 * GIB));
        let first = started(&launcher, asking(4 * GIB)).await;
        // The first has not used its memory yet: 7.3 GiB are free, more
        // than the second's 4. What it may come to use is counted, not that.
        launcher.set_readings(eight_gib_free(7 * GIB + 300 * MIB));
        for source in [JobSource::Push, JobSource::Poll] {
            match launcher.launch_from(asking(4 * GIB), source).await {
                Err(LaunchError::Committed(c)) => assert_eq!(
                    (c.committed_bytes, c.quota_bytes, c.needed_bytes),
                    (4 * GIB, 7 * GIB, 4 * GIB)
                ),
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(mock.start_count().await, 1);
        // A pull worker does not ask for a task of the machine's size, and
        // the status says why.
        assert_eq!(
            launcher.live_status().await.waiting_for.as_deref(),
            Some("memory committed to jobs: 4.0 GiB of 7.0 GiB, 4.0 GiB more asked")
        );
        // One that fits beside it starts: 7 of 7.
        let second = started(&launcher, asking(3 * GIB)).await;
        assert_eq!(mock.start_count().await, 2);

        // When one ends, its limit is no longer counted.
        mock.stop(&first, 0).await;
        launcher.job(&first, false).await.unwrap();
        let third = started(&launcher, asking(4 * GIB)).await;
        assert_eq!(mock.start_count().await, 3);
        for id in [&second, &third] {
            mock.stop(id, 0).await;
            launcher.job(id, false).await.unwrap();
        }
        assert!(launcher.live_status().await.waiting_for.is_none());
    }

    #[tokio::test]
    async fn the_memory_free_now_and_the_memory_committed_are_two_waits() {
        // Within what the jobs may commit (3 of 7), but the person at the PC
        // uses the memory: the physical wait, not the committed one.
        let (launcher, mock) = eight_gib(None);
        launcher.set_readings(eight_gib_free(2 * GIB));
        match launcher.launch(asking(3 * GIB)).await {
            Err(LaunchError::LowResources(short)) => {
                assert_eq!((short.resource, short.needed_bytes), ("memory", 3 * GIB))
            }
            other => panic!("{other:?}"),
        }
        // A job whose limit alone is more than the 7 GiB would wait forever:
        // refused, never cut down, even with nothing running.
        launcher.set_readings(eight_gib_free(7 * GIB + GIB / 2));
        match launcher.launch(asking(7 * GIB + GIB / 2)).await {
            Err(LaunchError::BadRequest(msg)) => assert_eq!(
                msg,
                "memory 8053063680 is above the 7516192768 bytes this machine commits to all its jobs"
            ),
            other => panic!("{other:?}"),
        }
        assert_eq!(mock.start_count().await, 0);

        // Not a shared PC: no limit is given or counted.
        let (launcher, mock, _) = harness(2);
        launcher.set_readings(eight_gib_free(7 * GIB));
        started(&launcher, asking(4 * GIB)).await;
        started(&launcher, asking(4 * GIB)).await;
        assert_eq!(mock.start_count().await, 2);
    }

    #[tokio::test]
    async fn a_small_pc_waits_for_its_owner_and_the_yes_is_kept_until_the_risk_changes() {
        let (launcher, mock, clock) = shared(4);
        launcher.set_readings(small_windows_pc());
        // Push, poll: no path starts a job, and nothing is stored.
        for source in [JobSource::Push, JobSource::Poll] {
            match refused(&launcher, source).await {
                LaunchError::AuthorizationRequired(found) => {
                    assert_eq!(found.len(), 1);
                    assert_eq!(found[0].code, crate::safety::SMALL_MACHINE);
                }
                other => panic!("{other:?}"),
            }
        }
        assert_eq!(mock.start_count().await, 0);
        assert_eq!(launcher.counts().unwrap().started, 0);
        let live = launcher.live_status().await;
        assert_eq!(live.safety.admission, Admission::AuthorizationRequired);
        assert!(live
            .waiting_for
            .unwrap()
            .starts_with("the owner of this computer has to authorize: SAFETY_SMALL_MACHINE"));

        // The owner says yes on the page: recorded, and jobs start, one after
        // the other, with no further question.
        let consent = launcher.authorize("page").unwrap();
        assert_eq!(consent.codes, vec![crate::safety::SMALL_MACHINE]);
        assert_eq!((consent.channel.as_str(), consent.at), ("page", T0 as i64));
        assert_eq!(consent.notice_version, crate::safety::NOTICE_VERSION);
        started(&launcher, job("alpine", None)).await;
        started(&launcher, job("alpine", None)).await;
        assert_eq!(mock.start_count().await, 2);
        let report = launcher.live_status().await.safety;
        assert_eq!(
            (report.level, report.admission),
            (Level::Warning, Admission::Open)
        );
        assert_eq!(report.incidents[0].kind, "authorization_granted");
        assert!(report.incidents[0]
            .detail
            .contains("notice v1, on the page"));
        // A second yes with nothing new to agree to is refused as such.
        assert_eq!(
            launcher.authorize("page"),
            Err(crate::safety::GrantError::NothingToAuthorize)
        );

        // A risk the owner was not shown: asked again, for that one only.
        let mut busier = small_windows_pc();
        busier.host.as_mut().unwrap().cpu_busy_percent = Some(80);
        launcher.set_readings(busier);
        match refused(&launcher, JobSource::Push).await {
            LaunchError::AuthorizationRequired(found) => {
                assert_eq!(found.len(), 1);
                assert_eq!(found[0].code, crate::safety::CPU_BUSY)
            }
            other => panic!("{other:?}"),
        }
        clock.set(T0 + 60);
        let consent = launcher.authorize("page").unwrap();
        assert_eq!(
            consent.codes,
            vec![crate::safety::CPU_BUSY, crate::safety::SMALL_MACHINE]
        );
        started(&launcher, job("alpine", None)).await;

        // The yes never lifts a block: the same PC with 600 MiB left.
        let mut critical = small_windows_pc();
        critical.host.as_mut().unwrap().memory_available = Some(600 * MIB);
        launcher.set_readings(critical);
        assert!(matches!(
            refused(&launcher, JobSource::Push).await,
            LaunchError::SafetyBlocked(_)
        ));

        // Withdrawn: the question is back.
        launcher.set_readings(small_windows_pc());
        assert!(launcher.revoke_authorization("page").unwrap());
        assert!(matches!(
            refused(&launcher, JobSource::Poll).await,
            LaunchError::AuthorizationRequired(_)
        ));
        assert_eq!(mock.start_count().await, 3);
        assert_eq!(
            launcher.live_status().await.safety.incidents[0].kind,
            "authorization_revoked"
        );
    }

    #[tokio::test]
    async fn the_yes_survives_a_restart_and_a_stale_host_feed_asks_again() {
        let (launcher, _, _) = shared(2);
        launcher.set_readings(small_windows_pc());
        launcher.authorize("terminal").unwrap();
        let mock = Arc::new(MockRuntime::new());
        let runtime: Arc<dyn Runtime> = mock.clone();
        let restarted = Launcher::with_clock(
            launcher.settings().clone(),
            runtime,
            Arc::new(FakeClock::new(T0 + 5)),
        )
        .unwrap();
        restarted.set_readings(small_windows_pc());
        started(&restarted, job("alpine", None)).await;
        assert_eq!(mock.start_count().await, 1);

        // The supervisor went quiet: the PC is not known to be fine.
        let mut silent = small_windows_pc();
        silent.host = None;
        restarted.set_readings(silent);
        match refused(&restarted, JobSource::Push).await {
            LaunchError::AuthorizationRequired(found) => {
                assert_eq!(found[0].code, crate::safety::HOST_UNKNOWN)
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn a_confirmed_oom_is_told_from_a_plain_kill_and_three_pause_new_jobs() {
        let (launcher, mock, clock) = shared(4);
        // Killed from outside, exit 137, and Docker does not say OOM.
        let plain = started(&launcher, job("alpine", None)).await;
        mock.stop(&plain, 137).await;
        launcher.on_exit(&plain, 137).await;
        let killed = launcher.job(&plain, false).await.unwrap().unwrap();
        assert!(!killed.oom_killed);
        assert!(callback_body(&killed).get("oom_killed").is_none());
        assert!(launcher.live_status().await.safety.incidents.is_empty());

        mock.oom_on_start(true).await;
        for n in 0..2u64 {
            clock.set(T0 + n * 60);
            let id = started(&launcher, job("alpine", None)).await;
            let job = launcher.job(&id, false).await.unwrap().unwrap();
            assert!(job.oom_killed);
            assert_eq!(
                (job.reason.as_deref(), job.exit_code),
                (Some(REASON_EXITED), Some(137))
            );
            assert_eq!(callback_body(&job)["oom_killed"], true);
            assert!(crate::jobs::failure_of(&job)
                .unwrap()
                .contains("ran out of memory"));
        }
        // The die event and a status request racing for the same job: once.
        let raced = launcher.last_job().unwrap().unwrap().id;
        tokio::join!(launcher.on_exit(&raced, 137), launcher.on_exit(&raced, 137));
        let ooms = |live: crate::status::Live| {
            live.safety
                .incidents
                .iter()
                .filter(|i| i.kind == "oom")
                .count()
        };
        assert_eq!(ooms(launcher.live_status().await), 2);
        // Two are not a pattern yet.
        assert_eq!(launcher.safety().admission, Admission::Open);
        clock.set(T0 + 120);
        let third = started(&launcher, job("alpine", None)).await;
        launcher.job(&third, false).await.unwrap();
        let starts = mock.start_count().await;

        // Three inside half an hour: nothing new starts, on any path.
        match refused(&launcher, JobSource::Poll).await {
            LaunchError::SafetyBlocked(found) => {
                assert_eq!(found[0].code, crate::safety::OOM_BREAKER)
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(mock.start_count().await, starts);
        let live = launcher.live_status().await;
        assert_eq!(live.safety.admission, Admission::Blocked);
        assert_eq!(
            live.safety
                .incidents
                .iter()
                .filter(|i| i.kind == "oom")
                .count(),
            3
        );
        // The pause is bounded: fifteen minutes after the last one it is over.
        clock.set(T0 + 120 + 899);
        assert_eq!(launcher.safety().admission, Admission::Blocked);
        clock.set(T0 + 120 + 900);
        mock.oom_on_start(false).await;
        started(&launcher, job("alpine", None)).await;
        assert_eq!(mock.start_count().await, starts + 1);
    }

    #[tokio::test]
    async fn a_job_held_at_its_cpu_limit_most_of_the_time_is_recorded() {
        use crate::runtime::Throttling;
        let (launcher, mock, _) = shared(2);
        let busy = started(&launcher, job("alpine", None)).await;
        mock.throttle(Some(Throttling {
            periods: 600,
            throttled_periods: 540,
        }))
        .await;
        launcher.sample_throttling().await;
        mock.stop(&busy, 0).await;
        launcher.on_exit(&busy, 0).await;
        let incidents = launcher.live_status().await.safety.incidents;
        assert_eq!(incidents[0].kind, "cpu_throttled");
        assert!(incidents[0].detail.contains("90% of its time"));
        // The job itself ended well: throttling is the limit doing its work.
        assert_eq!(
            ended(&launcher, &busy).await,
            (Some(REASON_EXITED.into()), Some(0))
        );

        // A short burst, or a job never sampled, records nothing.
        let calm = started(&launcher, job("alpine", None)).await;
        mock.throttle(Some(Throttling {
            periods: 100,
            throttled_periods: 90,
        }))
        .await;
        launcher.sample_throttling().await;
        mock.stop(&calm, 0).await;
        launcher.on_exit(&calm, 0).await;
        assert_eq!(launcher.live_status().await.safety.incidents.len(), 1);
        assert!(!Throttling {
            periods: 1000,
            throttled_periods: 400
        }
        .significant());
    }

    #[tokio::test]
    async fn images_no_job_used_for_30_days_are_removed_once_a_day() {
        let mock = Arc::new(MockRuntime::new());
        let runtime: Arc<dyn Runtime> = mock.clone();
        let clock = Arc::new(FakeClock::new(T0));
        let launcher = Launcher::with_clock(settings(2), runtime, clock.clone()).unwrap();
        let old = started(&launcher, job("alpine", None)).await;
        mock.stop(&old, 0).await;
        launcher.on_exit(&old, 0).await;
        // 29 days later another image is used; alpine is not yet 30 days old.
        clock.set(T0 + 29 * 86_400);
        let recent = started(&launcher, job("ghcr.io/owner/selenium-worker", None)).await;
        mock.stop(&recent, 0).await;
        launcher.on_exit(&recent, 0).await;
        let first = launcher.clean_unused().await.unwrap().unwrap();
        assert_eq!(first.images, 0);
        assert!(mock.removed_images().await.is_empty());
        // Already looked at today.
        clock.set(T0 + 29 * 86_400 + 3600);
        assert_eq!(launcher.clean_unused().await.unwrap(), None);
        // Two days later: alpine goes, the image used two days ago stays.
        clock.set(T0 + 31 * 86_400);
        let next = launcher.clean_unused().await.unwrap().unwrap();
        assert_eq!(next.images, 1);
        assert_eq!(mock.removed_images().await, vec!["alpine".to_string()]);
        assert_eq!(launcher.last_cleanup(), Some(next));
        // Forgotten once removed: not tried again.
        clock.set(T0 + 33 * 86_400 + CLEANUP_EVERY_SECS as u64);
        assert_eq!(launcher.clean_unused().await.unwrap().unwrap().images, 0);
        assert_eq!(mock.removed_images().await.len(), 1);
    }

    #[tokio::test]
    async fn a_download_in_progress_is_on_the_job_row_until_it_ends() {
        let (launcher, mock) = harness_with(2, |_| {});
        mock.hold_pull(120 << 20, 450 << 20).await;
        let id = match launcher.launch(job("alpine", None)).await.unwrap() {
            LaunchOutcome::Created(job) | LaunchOutcome::Existing(job) => job.id,
        };
        let mut row = launcher.store.get(&id).unwrap().unwrap();
        for _ in 0..200 {
            if row.pull.is_some() {
                break;
            }
            tokio::time::sleep(std::time::Duration::from_millis(5)).await;
            row = launcher.store.get(&id).unwrap().unwrap();
        }
        assert_eq!(
            crate::jobs::pull_text(&row, false).as_deref(),
            Some("downloading the image: 120 MiB of 450 MiB")
        );
        assert_eq!(
            crate::jobs::pull_text(&row, true).as_deref(),
            Some("baixando a imagem: 120 MiB de 450 MiB")
        );
        assert_eq!(
            launcher.live_status().await.pulling,
            vec![(id.clone(), 120 << 20, 450 << 20)]
        );
        mock.release_pull().await;
        launcher.settled().await;
        let row = launcher.store.get(&id).unwrap().unwrap();
        assert_eq!(row.pull, None);
        assert!(launcher.live_status().await.pulling.is_empty());
    }

    /// 0.4.2: a job that ends before the first reading of every job.
    #[tokio::test]
    async fn a_short_job_is_measured_by_its_early_readings() {
        use crate::runtime::Stats;
        let (launcher, mock) = harness_with(2, |_| {});
        let read = |cpu_ns| Stats {
            cpu_ns: Some(cpu_ns),
            memory_bytes: Some(200 << 20),
            ..Stats::default()
        };
        let id = started(&launcher, job("alpine", None)).await;
        mock.set_stats(Some(read(2_000_000_000))).await;
        launcher.sample_one(&id).await;
        mock.stop(&id, 0).await;
        launcher.on_exit(&id, 0).await;
        let row = launcher.store.get(&id).unwrap().unwrap();
        assert_eq!(
            (row.cpu_ms, row.memory_peak),
            (Some(2_000), Some(200 << 20))
        );
        // One that ended while Docker answered leaves nothing behind.
        launcher.sample_one(&id).await;
        assert!(launcher.samples.lock().unwrap().is_empty());
    }

    #[tokio::test]
    async fn a_job_records_its_cpu_time_its_memory_peak_its_network_and_its_disk() {
        use crate::runtime::Stats;
        let (launcher, mock) = harness_with(2, |_| {});
        let id = started(&launcher, job("alpine", None)).await;
        let read = |cpu_ns, memory| Stats {
            cpu_ns: Some(cpu_ns),
            memory_bytes: Some(memory),
            network_bytes: Some(cpu_ns / 100),
            ..Stats::default()
        };
        mock.set_stats(Some(read(2_000_000_000, 300 << 20))).await;
        launcher.sample_throttling().await;
        // Already in the row while it runs, for the page and `jobs`.
        let row = launcher.store.get(&id).unwrap().unwrap();
        assert_eq!(
            (row.cpu_ms, row.memory_peak),
            (Some(2_000), Some(300 << 20))
        );
        assert_eq!(
            crate::jobs::usage_text(&row).as_deref(),
            Some("cpu 2.0 s, memory peak 300 MiB, network 19 MiB so far")
        );
        // The peak is the most any reading saw; the CPU time, the last.
        mock.set_stats(Some(read(5_500_000_000, 120 << 20))).await;
        launcher.sample_throttling().await;
        // What it wrote to its disk is read once, as its container goes.
        mock.set_disk(Some(700 << 20)).await;
        mock.stop(&id, 0).await;
        launcher.on_exit(&id, 0).await;
        let row = launcher.store.get(&id).unwrap().unwrap();
        assert_eq!(
            (
                row.cpu_ms,
                row.memory_peak,
                row.network_bytes,
                row.disk_bytes
            ),
            (
                Some(5_500),
                Some(300 << 20),
                Some(55_000_000),
                Some(700 << 20)
            )
        );
        assert_eq!(
            crate::jobs::usage_text(&row).as_deref(),
            Some("cpu 5.5 s, memory peak 300 MiB, network 52 MiB, disk 700 MiB")
        );
        // Never read: nothing is made up.
        mock.set_stats(None).await;
        mock.set_disk(None).await;
        let quick = started(&launcher, job("alpine", None)).await;
        mock.stop(&quick, 0).await;
        launcher.on_exit(&quick, 0).await;
        let row = launcher.store.get(&quick).unwrap().unwrap();
        assert_eq!(
            (
                row.cpu_ms,
                row.memory_peak,
                row.network_bytes,
                row.disk_bytes
            ),
            (None, None, None, None)
        );
    }

    #[tokio::test]
    async fn outside_lend_hours_a_job_waits_and_nothing_is_stored() {
        // The test clock's day and hour are not one minute of Monday.
        let (launcher, mock) = harness_with(2, |s| {
            s.lend_hours = Some(crate::lending::LendHours::parse("mon 00:00-00:01").unwrap())
        });
        let keyed = LaunchRequest {
            job_key: Some("k-1".into()),
            ..job("alpine", None)
        };
        match launcher.launch(keyed).await {
            Err(LaunchError::NotLending(hold)) => {
                assert_eq!(hold.code, crate::lending::OUTSIDE_LEND_HOURS);
                assert!(hold
                    .detail
                    .starts_with("outside lend_hours mon 00:00-00:01 (now "));
            }
            other => panic!("{other:?}"),
        }
        assert_eq!(mock.start_count().await, 0);
        assert!(launcher.store.get_by_key("k-1").unwrap().is_none());
        let live = launcher.live_status().await;
        assert!(live.waiting_for.unwrap().starts_with("outside lend_hours"));
        assert_eq!(
            live.computer.hold.map(|h| h.code).as_deref(),
            Some(crate::lending::OUTSIDE_LEND_HOURS)
        );
    }

    #[tokio::test]
    async fn docker_failing_under_a_shared_pc_fails_the_request_and_not_the_worker() {
        let (launcher, mock, _) = shared(1);
        mock.fail_lists(true).await;
        assert!(matches!(
            refused(&launcher, JobSource::Push).await,
            LaunchError::Unavailable(_)
        ));
        let live = launcher.live_status().await;
        assert!(live.docker_error.is_some());
        mock.fail_lists(false).await;
        started(&launcher, job("alpine", None)).await;
        assert_eq!(mock.start_count().await, 1);
    }

    /// Waits, up to two seconds, for something the background start does.
    async fn eventually(
        what: &str,
        mut done: impl FnMut() -> std::pin::Pin<Box<dyn std::future::Future<Output = bool> + Send>>,
    ) {
        for _ in 0..200 {
            if done().await {
                return;
            }
            tokio::time::sleep(std::time::Duration::from_millis(10)).await;
        }
        panic!("never: {what}");
    }

    /// A server of 8 GiB that keeps 1 GiB: two jobs of 4 GiB each fit what
    /// is free now, not what they may come to use together.
    #[tokio::test]
    async fn a_server_refuses_a_job_whose_memory_the_running_ones_already_committed() {
        let (launcher, mock) = harness_with(4, |s| {
            s.server = true;
            s.min_free_memory = GIB;
            s.max_job_memory = Some(4 * GIB);
        });
        launcher.set_readings(eight_gib_free(7 * GIB + GIB / 2));
        started(&launcher, asking(4 * GIB)).await;
        match launcher.launch(asking(4 * GIB)).await {
            Err(LaunchError::Committed(c)) => {
                assert_eq!((c.committed_bytes, c.quota_bytes), (4 * GIB, 7 * GIB))
            }
            other => panic!("{other:?}"),
        }
        // No safety assessment and no owner's consent: nobody uses a server.
        assert!(!launcher.safety().applies);
        assert_eq!(mock.start_count().await, 1);
        let metrics = launcher.metrics_more().await.unwrap();
        assert!(
            metrics.contains("shutup_and_run_refusals_total{reason=\"memory_committed\"} 1"),
            "{metrics}"
        );
        assert!(
            metrics.contains("shutup_and_run_start_seconds_count 1"),
            "{metrics}"
        );
        assert!(
            metrics.contains("shutup_and_run_jobs{state=\"running\"} 1"),
            "{metrics}"
        );
    }

    fn edit(
        slots: usize,
        job: Option<u64>,
        free: Option<u64>,
        revision: i64,
    ) -> crate::capacity::Edit {
        crate::capacity::Edit {
            max_slots: slots,
            max_job_memory_bytes: job,
            min_free_memory_bytes: free,
            revision,
            operation_id: format!("{:032x}", revision + 1),
        }
    }

    /// 0.4.9: the owner's server had 4 slots and room for two, since a task
    /// that used 1 GiB held the whole limit.
    #[tokio::test]
    async fn a_known_task_holds_what_it_uses_and_not_its_whole_limit() {
        let (launcher, mock) = harness_with(4, |s| {
            s.server = true;
            s.remote_max_slots = Some(256);
            s.min_free_memory = GIB;
            s.max_job_memory = Some(2 * GIB);
        });
        launcher.set_readings(eight_gib_free(7 * GIB));
        let named = |who: &str| {
            let mut req = job("alpine", None);
            req.env.insert("COMPUTERNAME".into(), who.into());
            req
        };
        let held = |launcher: &Arc<Launcher>| launcher.store.committed_memory().unwrap();
        let run = |who: &'static str, peak: u64, oom: bool| {
            let (launcher, mock) = (launcher.clone(), mock.clone());
            async move {
                let id = started(&launcher, named(who)).await;
                launcher
                    .store
                    .set_usage(&id, None, Some(peak), None)
                    .unwrap();
                if oom {
                    launcher.store.mark_oom(&id).unwrap();
                }
                mock.stop(&id, 0).await;
                launcher.on_exit(&id, 0).await;
            }
        };
        for _ in 0..3 {
            run("light", GIB, false).await;
        }
        run("heavy", 2 * GIB - 1, false).await;
        // Another task of the same image is not known by the light one's.
        let heavy = started(&launcher, named("heavy")).await;
        assert_eq!(held(&launcher), 2 * GIB);
        let light = started(&launcher, named("light")).await;
        assert_eq!(held(&launcher), 2 * GIB + 5 * GIB / 4);
        // The container keeps its whole limit: what it holds is a count.
        let specs = mock.specs().await;
        assert_eq!(specs.last().unwrap().memory_bytes, Some(2 * GIB as i64));
        // One that uses more than was kept for it counts as what it uses.
        launcher
            .store
            .set_usage(&light, None, Some(3 * GIB / 2), None)
            .unwrap();
        assert_eq!(held(&launcher), 2 * GIB + 3 * GIB / 2);
        // A request that names its memory holds that.
        let mut asked = named("light");
        asked.memory_bytes = Some(GIB as i64 / 2);
        let small = started(&launcher, asked).await;
        assert_eq!(held(&launcher), 4 * GIB);
        for id in [heavy, light, small] {
            mock.stop(&id, 0).await;
            launcher.on_exit(&id, 0).await;
        }
        // One run out of memory: the whole limit again.
        run("light", GIB, true).await;
        started(&launcher, named("light")).await;
        assert_eq!(held(&launcher), 2 * GIB);
    }

    #[tokio::test]
    async fn the_memory_set_from_the_panel_is_in_force_at_once_and_the_last_word_wins() {
        use crate::capacity::Refused;
        let (launcher, mock) = harness_with(4, |s| {
            s.server = true;
            s.remote_max_slots = Some(256);
            s.min_free_memory = 2 * GIB;
            s.max_job_memory = Some(4 * GIB);
        });
        launcher.set_readings(eight_gib_free(7 * GIB));
        let config = launcher.settings().clone();
        let running = started(&launcher, job("alpine", None)).await;
        assert!(launcher.launch(job("alpine", None)).await.is_err());
        for (bad, why) in [
            (edit(4, Some(1 << 20), None, 0), Refused::Memory),
            (edit(4, None, Some(1 << 20), 0), Refused::Memory),
            // 7 GiB for a job and 2 for the machine, of 8.
            (edit(4, Some(7 * GIB), None, 0), Refused::Memory),
            (edit(257, None, None, 0), Refused::Ceiling),
        ] {
            assert_eq!(launcher.change_capacity(&bad).await.unwrap_err(), why);
        }
        let first = edit(4, Some(2 * GIB), Some(GIB), 0);
        let change = launcher.change_capacity(&first).await.unwrap().unwrap();
        assert_eq!(change.previous_max_job_memory_bytes, Some(4 * GIB));
        assert_eq!(change.min_free_memory_bytes, Some(GIB));
        // Sent twice, done once; and an older page changes nothing.
        let again = launcher.change_capacity(&first).await.unwrap().unwrap();
        assert_eq!(again.revision, 1);
        let mut stale = edit(4, Some(GIB), None, 0);
        stale.operation_id = "f".repeat(32);
        assert!(launcher.change_capacity(&stale).await.unwrap().is_none());
        // The one running keeps what it was given; the next has the new limit.
        let next = started(&launcher, job("alpine", None)).await;
        assert_eq!(launcher.store.committed_memory().unwrap(), 6 * GIB);
        let health = launcher.machine_health();
        assert_eq!(health["memory_for_jobs_bytes"], 7 * GIB);
        assert_eq!(health["memory_reserved_bytes"], 6 * GIB);
        assert_eq!(health["jobs_fit"], json!({"min": 3, "max": 3}));
        for id in [running, next] {
            mock.stop(&id, 0).await;
            launcher.on_exit(&id, 0).await;
        }
        let start = |settings: Settings| {
            let it = Launcher::new(settings, mock.clone()).unwrap();
            let now = crate::capacity::Values::of(&it.effective());
            (now.job_memory.unwrap() / GIB, now.free_memory / GIB)
        };
        assert_eq!(start(config.clone()), (2, 1), "it outlives a restart");
        // The machine's config changed one of them since: that one is its.
        let mut local = config.clone();
        local.max_job_memory = Some(3 * GIB);
        assert_eq!(start(local.clone()), (3, 1));
        assert_eq!(start(local.clone()), (3, 1));
        // Remote edits turned off at the machine: all of them are its.
        local.remote_max_slots = None;
        assert_eq!(start(local), (3, 2));
    }

    #[tokio::test]
    async fn the_panel_does_not_set_a_limit_under_what_a_repeat_asks() {
        let (launcher, _) = harness_with(4, |s| {
            s.server = true;
            s.remote_max_slots = Some(256);
            s.max_job_memory = Some(4 * GIB);
        });
        let row = crate::store::RepeatRow {
            paused_until: 0,
            env_revision: 0,
            env_edit_id: None,
            id: "night".into(),
            job_key: None,
            request: json!({"image": "alpine", "memory": "3g"}).to_string(),
            plan: json!({"after_secs": 60}).to_string(),
            created_at: 0,
            runs: 0,
            failures: 0,
            last_job: None,
            accounted_job: None,
            next_at: crate::repeat::NOT_DUE,
            note: None,
            lent_to: None,
            may_yield: false,
        };
        launcher.store.insert_repeat(&row).unwrap();
        assert_eq!(
            launcher
                .change_capacity(&edit(4, Some(2 * GIB), None, 0))
                .await
                .unwrap_err(),
            crate::capacity::Refused::Repeat
        );
        let change = launcher
            .change_capacity(&edit(4, Some(3 * GIB), None, 0))
            .await;
        assert!(change.unwrap().is_some());
    }

    #[tokio::test]
    async fn no_more_than_max_starting_jobs_start_at_once_and_the_rest_wait_their_turn() {
        let (launcher, mock) = harness_with(5, |s| s.max_starting = Some(2));
        mock.hold_pull(1, 2).await;
        let mut ids = Vec::new();
        for _ in 0..3 {
            // Accepted at once, each with its slot.
            match launcher.launch(job("alpine", None)).await.unwrap() {
                LaunchOutcome::Created(job) => ids.push(job.id),
                other => panic!("{other:?}"),
            }
        }
        let m = mock.clone();
        eventually("two pulls", move || {
            let m = m.clone();
            Box::pin(async move { m.pulls().await.len() == 2 })
        })
        .await;
        assert!(launcher.starts_full());
        assert_eq!(launcher.slots().await.unwrap().used, 3);
        let listed = launcher.unfinished().await.unwrap();
        assert_eq!(listed.len(), 3);
        assert!(listed.iter().all(|(_, starting)| *starting));

        // The two start; each keeps its turn for its first seconds, so the
        // third still waits and has not even pulled.
        mock.release_pull().await;
        mock.release_pull().await;
        let m = mock.clone();
        eventually("two starts", move || {
            let m = m.clone();
            Box::pin(async move { m.start_count().await == 2 })
        })
        .await;
        tokio::time::sleep(std::time::Duration::from_millis(100)).await;
        assert_eq!(mock.pulls().await.len(), 2);
        assert_eq!(mock.start_count().await, 2);

        // Canceled while it waits: it ends without pulling or starting.
        assert!(launcher.stop(&ids[2]).await.unwrap());
        launcher.settled().await;
        let third = launcher.job(&ids[2], false).await.unwrap().unwrap();
        assert_eq!(third.reason.as_deref(), Some(REASON_LAUNCHER));
        assert_eq!(mock.pulls().await.len(), 2);

        // One of the two ends in its first seconds: its turn goes to the
        // next job at once.
        assert!(launcher.starts_full());
        launcher.on_exit(&ids[0], 0).await;
        assert!(!launcher.starts_full());
        launcher.launch(job("alpine", None)).await.unwrap();
        let m = mock.clone();
        eventually("a third pull", move || {
            let m = m.clone();
            Box::pin(async move { m.pulls().await.len() == 3 })
        })
        .await;

        // Without the setting nothing waits.
        let (launcher, mock) = harness_with(5, |_| {});
        assert!(!launcher.starts_full());
        for _ in 0..3 {
            started(&launcher, job("alpine", None)).await;
        }
        assert_eq!(mock.start_count().await, 3);
    }

    #[tokio::test]
    async fn two_jobs_of_one_concurrency_key_run_and_a_third_is_refused_until_one_ends() {
        let (launcher, mock, _) = harness(6);
        let of = |key: &str| {
            let mut request = job("alpine", None);
            request.concurrency_key = Some(key.into());
            request
        };
        let first = started(&launcher, of("lawyer-0001")).await;
        started(&launcher, of("lawyer-0001")).await;
        for source in [JobSource::Push, JobSource::Poll] {
            match launcher.launch_from(of("lawyer-0001"), source).await {
                Err(LaunchError::KeyBusy(busy)) => assert_eq!(
                    (busy.concurrency_key.as_str(), busy.running, busy.limit),
                    ("lawyer-0001", 2, 2)
                ),
                other => panic!("{other:?}"),
            }
        }
        // Another key, and a job with none, are not counted against it.
        started(&launcher, of("lawyer-0002")).await;
        started(&launcher, job("alpine", None)).await;
        let listed = launcher.unfinished().await.unwrap();
        let keys: Vec<Option<&str>> = listed
            .iter()
            .map(|(row, _)| row.concurrency_key.as_deref())
            .collect();
        assert_eq!(
            keys,
            [
                Some("lawyer-0001"),
                Some("lawyer-0001"),
                Some("lawyer-0002"),
                None
            ]
        );
        // One ends: the key has room again.
        mock.stop(&first, 0).await;
        launcher.job(&first, false).await.unwrap();
        started(&launcher, of("lawyer-0001")).await;
        assert_eq!(mock.start_count().await, 5);
        let metrics = launcher.metrics_more().await.unwrap();
        assert!(
            metrics.contains("shutup_and_run_refusals_total{reason=\"concurrency_key_busy\"} 2"),
            "{metrics}"
        );
        // The key has the shape of a job_key, never more.
        match launcher.launch(of("a key with spaces")).await {
            Err(LaunchError::BadRequest(msg)) => {
                assert!(msg.starts_with("concurrency_key must be"))
            }
            other => panic!("{other:?}"),
        }
    }

    #[tokio::test]
    async fn pull_policy_missing_pulls_an_image_once_and_default_shm_fills_a_job_that_names_none() {
        let (launcher, mock) = harness_with(3, |s| {
            s.pull_policy = crate::config::PullPolicy::Missing;
            s.default_job_shm = Some(GIB);
        });
        started(&launcher, job("alpine", None)).await;
        let mut own = job("alpine", None);
        own.shm_bytes = Some(2 * GIB as i64);
        started(&launcher, own).await;
        assert_eq!(mock.pulls().await, ["alpine"]);
        let shm: Vec<Option<i64>> = mock.specs().await.iter().map(|s| s.shm_bytes).collect();
        assert_eq!(shm, [Some(GIB as i64), Some(2 * GIB as i64)]);
        let metrics = launcher.metrics_more().await.unwrap();
        assert!(
            metrics.contains("shutup_and_run_pulls_skipped_total 1"),
            "{metrics}"
        );
        assert!(
            metrics.contains("shutup_and_run_pull_seconds_count 1"),
            "{metrics}"
        );

        // The default: every job asks the registry.
        let (launcher, mock, _) = harness(3);
        started(&launcher, job("alpine", None)).await;
        started(&launcher, job("alpine", None)).await;
        assert_eq!(mock.pulls().await.len(), 2);
        assert_eq!(mock.specs().await[0].shm_bytes, None);
    }

    /// A server on a clock of the test's, with a history of its own.
    fn tidy_server(
        now: u64,
        tweak: impl Fn(&mut Settings),
    ) -> (Arc<Launcher>, Arc<MockRuntime>, Arc<FakeClock>) {
        let mock = Arc::new(MockRuntime::new());
        let clock = Arc::new(FakeClock::new(now));
        let runtime: Arc<dyn Runtime> = mock.clone();
        let mut settings = settings(2);
        settings.server = true;
        let hours = crate::config::DEFAULT_CLEANUP_HOURS;
        settings.cleanup_hours = Some(crate::lending::LendHours::parse(hours).unwrap());
        tweak(&mut settings);
        let launcher = Launcher::with_clock(settings, runtime, clock.clone()).unwrap();
        (launcher, mock, clock)
    }

    /// The Unix second of `hour` on this machine's clock, some day of 2023.
    fn at_hour(hour: u64) -> u64 {
        const MIDNIGHT: i64 = 1_700_006_400;
        (MIDNIGHT - crate::lending::offset_secs(None, MIDNIGHT)) as u64 + hour * 3600
    }

    #[tokio::test]
    async fn a_server_cleans_up_every_12_hours_with_jobs_running_and_makes_up_a_missed_time() {
        // Installed or updated at 10: the time that passed is not owed.
        let (launcher, mock, clock) = tidy_server(at_hour(10), |_| {});
        let id = started(&launcher, job("alpine", None)).await;
        assert_eq!(launcher.cleanup_if_due().await.unwrap(), None);
        clock.set(at_hour(13) - 1);
        assert_eq!(launcher.cleanup_if_due().await.unwrap(), None);
        // At 13, with a job running, once.
        clock.set(at_hour(13) + 60);
        let cleaned = launcher.cleanup_if_due().await.unwrap().unwrap();
        assert_eq!((cleaned.trigger, cleaned.status), ("automatic", "success"));
        assert_eq!(launcher.slots().await.unwrap().used, 1);
        for later in [120, 1800, 3600, 11 * 3600] {
            clock.set(at_hour(13) + later);
            assert_eq!(launcher.cleanup_if_due().await.unwrap(), None, "{later}");
        }
        clock.set(at_hour(25));
        assert!(launcher.cleanup_if_due().await.unwrap().is_some());
        // The server was off at 13 of the next day, and came back at 20.
        clock.set(at_hour(24 + 20));
        assert!(launcher.cleanup_if_due().await.unwrap().is_some());
        assert_eq!(launcher.cleanup_if_due().await.unwrap(), None);
        assert_eq!(mock.running_ids().await, [id]);
        assert_eq!(mock.prunes().await, (0, 0));

        // A window that never closes: once in 12 hours.
        let (launcher, _, clock) = tidy_server(at_hour(10), |s| {
            s.cleanup_hours = Some(crate::lending::LendHours::parse("mon-sun").unwrap());
        });
        assert!(launcher.cleanup_if_due().await.unwrap().is_some());
        clock.set(at_hour(21));
        assert_eq!(launcher.cleanup_if_due().await.unwrap(), None);
        clock.set(at_hour(22));
        assert!(launcher.cleanup_if_due().await.unwrap().is_some());
    }

    #[tokio::test]
    async fn a_disk_near_its_minimum_is_cleaned_at_once_and_of_younger_images() {
        const DAY: u64 = 86_400;
        let reading = |disk| crate::safety::Readings {
            inner: crate::safety::Inner {
                disk_free: Some(disk),
                ..Default::default()
            },
            ..Default::default()
        };
        let (launcher, mock, clock) = tidy_server(at_hour(3), |s| s.min_free_disk = 10 * GIB);
        launcher.set_readings(reading(50 * GIB));
        assert!(launcher.cleanup_if_due().await.unwrap().is_none());
        let id = started(&launcher, job("alpine", None)).await;
        mock.stop(&id, 0).await;
        launcher.job(&id, false).await.unwrap();
        clock.set(at_hour(3) + 8 * DAY);
        // The time missed is made up; 8 days are not enough with room.
        assert_eq!(launcher.cleanup_if_due().await.unwrap().unwrap().images, 0);
        assert_eq!(launcher.cleanup_if_due().await.unwrap(), None);
        // At once, and not hours after the pass that found room.
        launcher.set_readings(reading(19 * GIB));
        let cleaned = launcher.cleanup_if_due().await.unwrap().unwrap();
        assert_eq!((cleaned.trigger, cleaned.images), ("low_disk", 1));
        assert_eq!(mock.removed_images().await, ["alpine"]);
        // It stays low: not again at every look.
        clock.set(at_hour(8) + 8 * DAY);
        assert_eq!(launcher.cleanup_if_due().await.unwrap(), None);
        clock.set(at_hour(9) + 8 * DAY);
        let again = launcher.cleanup_if_due().await.unwrap().unwrap();
        assert_eq!(again.trigger, "low_disk");
    }

    #[tokio::test]
    async fn an_image_with_no_tag_goes_after_a_week_so_and_one_named_by_digest_stays() {
        const DAY: u64 = 86_400;
        let (launcher, mock, clock) = tidy_server(at_hour(3), |_| {});
        let pinned = format!("alpine@sha256:{}", "a".repeat(64));
        launcher
            .store
            .touch_image(&pinned, at_hour(3) as i64)
            .unwrap();
        mock.set_untagged(&["sha256:old", &pinned, "sha256:back"])
            .await;
        assert_eq!(launcher.clean_now().await.unwrap().untagged, 0);
        clock.set(at_hour(3) + 6 * DAY);
        // One had a tag or a container again for a while: its week starts over.
        mock.set_untagged(&["sha256:old", &pinned]).await;
        assert_eq!(launcher.clean_now().await.unwrap().untagged, 0);
        mock.set_untagged(&["sha256:old", &pinned, "sha256:back"])
            .await;
        clock.set(at_hour(3) + 7 * DAY);
        let cleaned = launcher.clean_now().await.unwrap();
        assert_eq!((cleaned.untagged, cleaned.errors), (1, 0));
        assert_eq!(cleaned.protected_images, 1);
        assert_eq!(mock.removed_images().await, ["sha256:old"]);
    }

    #[cfg(target_os = "linux")]
    #[tokio::test]
    async fn a_log_nothing_bounds_is_cut_and_said_and_the_others_are_left() {
        use crate::cutlogs::tests::docker_log;
        const LIMIT: u64 = crate::cutlogs::MIN_LIMIT;
        let logs: Vec<_> = ["wild", "bounded", "driver", "small"]
            .map(|name| {
                let bytes = if name == "small" { LIMIT } else { LIMIT + 9 };
                (name, docker_log(name, bytes))
            })
            .into();
        let home = logs[0].1 .0.clone();
        let (launcher, mock, _) = tidy_server(at_hour(3), |s| {
            s.history_path = home.join("jobs.db");
            s.container_log_limit = Some(LIMIT);
        });
        let list = logs
            .iter()
            .map(|(name, (_, id, path))| crate::runtime::Container {
                id: id.clone(),
                running: true,
                name: name.to_string(),
                image: "registry.example.com/tool:1".into(),
                log_path: Some(path.display().to_string()),
                log_bounded: *name == "bounded",
                log_json: *name != "driver",
                ..Default::default()
            });
        mock.set_containers(list.collect()).await;
        assert_eq!(launcher.cut_logs().await.unwrap(), 1);
        assert_eq!(launcher.cut_logs().await.unwrap(), 0, "nothing left to cut");
        let size = |i: usize| {
            let meta = std::fs::metadata(&logs[i].1 .2).unwrap();
            crate::cutlogs::on_disk(&meta)
        };
        assert_eq!([size(1), size(2), size(3)], [LIMIT + 9, LIMIT + 9, LIMIT]);
        assert!(size(0) < LIMIT / 4);
        let machine = launcher.machine_health();
        assert_eq!(
            machine["maintenance"]["last_cut"],
            json!({"at": at_hour(3), "container": "wild",
                "image": "registry.example.com/tool:1",
                "before_bytes": LIMIT + 9, "freed_bytes": LIMIT + 9 - size(0), "kept": true})
        );
        assert_eq!(machine["maintenance"]["log_limit_bytes"], LIMIT);

        // Turned off, nothing is looked at.
        let (off, mock, _) = tidy_server(at_hour(3), |_| {});
        mock.set_containers(vec![crate::runtime::Container {
            id: logs[1].1 .1.clone(),
            log_path: Some(logs[1].1 .2.display().to_string()),
            log_json: true,
            ..Default::default()
        }])
        .await;
        assert_eq!(off.cut_logs().await.unwrap(), 0);
        assert_eq!(size(1), LIMIT + 9);
        for (_, (root, ..)) in &logs {
            std::fs::remove_dir_all(root).unwrap();
        }
    }
}
