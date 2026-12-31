use async_trait::async_trait;
use std::net::SocketAddr;

#[derive(Clone)]
pub struct StartSpec {
    pub image: String,
    pub env: Vec<String>,
    pub command: Option<Vec<String>>,
    pub deadline_unix: u64,
    pub nano_cpus: Option<i64>,
    pub memory_bytes: Option<i64>,
    pub shm_bytes: Option<i64>,
    /// Read-only file mounts, `host:container:ro`. Only the machine's own
    /// certificate passthrough fills this. A request has no field for it.
    pub binds: Vec<String>,
}

/// The names of `env`, never its values: a job's env goes into its
/// container and nowhere else, a log line of this included.
impl std::fmt::Debug for StartSpec {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        let names: Vec<&str> = self
            .env
            .iter()
            .map(|pair| pair.split_once('=').map_or(pair.as_str(), |(name, _)| name))
            .collect();
        f.debug_struct("StartSpec")
            .field("image", &self.image)
            .field("env", &names)
            .field("command", &self.command)
            .field("deadline_unix", &self.deadline_unix)
            .field("nano_cpus", &self.nano_cpus)
            .field("memory_bytes", &self.memory_bytes)
            .field("shm_bytes", &self.shm_bytes)
            .field("binds", &self.binds)
            .finish()
    }
}

/// What a micro app's container is made of.
#[derive(Clone)]
pub struct AppSpec {
    pub name: String,
    pub image: String,
    pub env: Vec<String>,
    pub command: Option<Vec<String>>,
    /// A micro app's code, packed: `command` then has the program too, in
    /// the place of the image's.
    pub code: Option<Vec<u8>>,
    pub nano_cpus: i64,
    pub memory_bytes: i64,
    /// Its folder on this machine, at `/data` in the container.
    pub data: std::path::PathBuf,
}

/// A micro app's container, as Docker says it is.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct AppSeen {
    pub running: bool,
    /// Docker waits to start it again.
    pub restarting: bool,
    pub exit_code: i64,
    pub oom: bool,
    /// How many times Docker started it again by itself.
    pub restarts: i64,
    /// Its address on the apps' network, while it runs.
    pub address: Option<std::net::IpAddr>,
}

/// What Docker says it applied to a container.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Applied {
    pub nano_cpus: i64,
    pub memory_bytes: i64,
    pub memory_swap: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Inspected {
    Running,
    Exited { exit_code: i64 },
    NotFound,
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct RuntimeError(pub String);

impl RuntimeError {
    pub fn new(msg: impl Into<String>) -> Self {
        Self(msg.into())
    }
}

/// The one port the local page's screen view reaches in a job's container:
/// where noVNC (websockify) serves by convention. Not a setting.
pub const SCREEN_PORT: u16 = 6080;

/// Bytes so far, and the size known so far, of an image download.
pub type Progress<'a> = dyn Fn(u64, u64) + Send + Sync + 'a;

#[async_trait]
pub trait Runtime: Send + Sync {
    /// `progress` hears the bytes downloaded so far and the size of the
    /// layers known until then, now and then while a download lasts.
    async fn pull(&self, image: &str, progress: &Progress<'_>) -> Result<(), RuntimeError>;
    /// The image is on this machine already, as named. For `pull_policy`
    /// `missing` and `never`; a runtime that cannot tell says no: the job
    /// pulls, or under `never` is refused.
    async fn has_image(&self, _image: &str) -> bool {
        false
    }
    /// The job ids of this worker's running containers (a container not
    /// named after a job: its Docker id), one each.
    async fn running_ids(&self) -> Result<Vec<String>, RuntimeError>;
    /// `id` is the job id. The container is named after it, and every other
    /// call takes that same id.
    async fn start(&self, id: &str, spec: &StartSpec) -> Result<(), RuntimeError>;
    /// Immutable Docker image configuration digest actually used by this
    /// container (not the mutable tag, nor a registry manifest digest).
    async fn image_id(&self, _id: &str) -> Result<Option<String>, RuntimeError> {
        Ok(None)
    }
    async fn inspect(&self, id: &str) -> Result<Inspected, RuntimeError>;
    /// The limits on a container that still exists. None when it is gone.
    async fn applied(&self, id: &str) -> Result<Option<Applied>, RuntimeError>;
    async fn list_expired(&self, now_unix: u64) -> Result<Vec<String>, RuntimeError>;
    async fn kill(&self, id: &str) -> Result<(), RuntimeError>;
    async fn tail_logs(&self, id: &str, lines: usize) -> Result<String, RuntimeError>;
    async fn remove(&self, id: &str) -> Result<(), RuntimeError>;
    /// Server janitor. A missing container does not count as a removal.
    async fn remove_stopped(&self, id: &str) -> Result<bool, RuntimeError> {
        self.remove(id).await.map(|_| true)
    }
    async fn local_image_id(&self, _image: &str) -> Result<Option<String>, RuntimeError> {
        Ok(None)
    }
    /// Stopped containers that still carry our label.
    async fn list_stopped(&self) -> Result<Vec<String>, RuntimeError>;
    async fn image_in_use(&self, image: &str) -> Result<bool, RuntimeError>;
    async fn remove_image(&self, image: &str) -> Result<(), RuntimeError>;
    /// Remove our containers left in `created` after a crash between create and start.
    async fn cleanup_created(&self) -> Result<usize, RuntimeError>;
    /// Did the kernel kill a process of this stopped container for memory?
    /// What Docker recorded (`State.OOMKilled`), not a guess from exit 137.
    async fn oom_killed(&self, _id: &str) -> Result<bool, RuntimeError> {
        Ok(false)
    }
    /// One reading of a running container's counters: its CPU throttling,
    /// the CPU time it has used, the memory it holds and the bytes it moved. None where the
    /// daemon does not say.
    async fn stats(&self, _id: &str) -> Result<Option<Stats>, RuntimeError> {
        Ok(None)
    }
    /// When a running job last printed something, in Unix seconds. None: it
    /// printed nothing yet, or this runtime does not see it (Docker).
    fn last_output_at(&self, _id: &str) -> Option<i64> {
        None
    }
    /// What a stopped container wrote to its own layer (`SizeRw`), read
    /// just before it is removed. None where the daemon does not say.
    async fn disk_written(&self, _id: &str) -> Result<Option<u64>, RuntimeError> {
        Ok(None)
    }
    /// Removes images no tag points at any more (a tag pulled again leaves
    /// the old one behind) and that no container uses. The bytes it freed.
    async fn prune_dangling(&self) -> Result<u64, RuntimeError> {
        Ok(0)
    }
    /// Images with no tag any more that no container uses, running or
    /// stopped: a server's cleanup removes one only after it stayed so for
    /// days (`launcher::UNTAGGED_DAYS`).
    async fn untagged_images(&self) -> Result<Vec<String>, RuntimeError> {
        Ok(Vec::new())
    }
    /// Removes the anonymous volumes no container uses (a container's own
    /// go with it; these are what a crash or a hand left behind). Never a
    /// named volume. How many it removed.
    async fn prune_volumes(&self) -> Result<u64, RuntimeError> {
        Ok(0)
    }
    /// Where the page's screen view reaches a running container: its address
    /// on Docker's bridge, port [`SCREEN_PORT`]. From the daemon, never from
    /// a request. None when the container is not running or has no address.
    async fn screen_address(&self, _id: &str) -> Result<Option<SocketAddr>, RuntimeError> {
        Ok(None)
    }
    /// Every container the daemon keeps, this worker's and anyone else's,
    /// for a server's diagnostics (`src/diagnostics.rs`): read only, and a
    /// container that is not a job is inspected for what it may do. A
    /// runtime without a daemon to ask says none.
    async fn containers(&self) -> Result<Vec<Container>, RuntimeError> {
        Ok(Vec::new())
    }
    /// Makes and starts a micro app's container (`src/apps.rs`): it has no
    /// deadline, Docker starts it again when it ends or the machine does, and
    /// it is on a network of its own where nothing else answers it. `id` as
    /// for a job, and the other calls take the same.
    async fn app_create(&self, _id: &str, _spec: &AppSpec) -> Result<(), RuntimeError> {
        Err(RuntimeError::new("no containers here"))
    }
    /// A micro app's container as it is now. None: none of that name.
    /// An error too when the name is of a container that is not an app's.
    async fn app_see(&self, _id: &str) -> Result<Option<AppSeen>, RuntimeError> {
        Ok(None)
    }
    /// Of `image`, the exact one a micro app's container was made of, as its
    /// registry names it for good (`repo@sha256:…`). None: made or loaded at
    /// the machine, no registry has it.
    async fn app_image(&self, _id: &str, _image: &str) -> Option<String> {
        None
    }
    /// Starts one that is stopped.
    async fn app_start(&self, _id: &str) -> Result<(), RuntimeError> {
        Err(RuntimeError::new("no containers here"))
    }
    async fn app_rename(&self, _id: &str, _to: &str) -> Result<(), RuntimeError> {
        Err(RuntimeError::new("no containers here"))
    }
    /// Holds every process of it, or lets them go on.
    async fn app_pause(&self, _id: &str, _pause: bool) -> Result<(), RuntimeError> {
        Err(RuntimeError::new("no containers here"))
    }
    /// The one port an image says it listens on. None: it says none, or many.
    async fn image_port(&self, _image: &str) -> Option<u16> {
        None
    }
    /// The end of a container's stdout and stderr, at most `max_bytes`, for
    /// the job's log file. A runtime that streams overrides this.
    async fn output(&self, id: &str, max_bytes: usize) -> Result<Vec<u8>, RuntimeError> {
        let text = self.tail_logs(id, 100_000).await?;
        Ok(crate::joblogs::clip(text.as_bytes(), max_bytes).to_vec())
    }
}

/// A container as a server's diagnostics see it. Its image is the daemon's
/// text and goes out only through `diagnostics::clean`.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Container {
    /// Docker's full id: what `/proc/PID/cgroup` names.
    pub id: String,
    /// One of this worker's jobs (its label).
    pub ours: bool,
    /// One of its micro apps.
    pub app: bool,
    pub running: bool,
    pub image: String,
    /// The name a person knows it by, without Docker's slash.
    pub name: String,
    /// Inspected for containers that are not ours; None when not asked.
    pub privileged: Option<bool>,
    /// Ports published on the host: the address it listens on and the port.
    pub published: Vec<(String, u16)>,
    /// Its `json-file` log, and whether a `max-size` bounds it. Another
    /// driver counts as bounded: nothing here knows how it keeps its logs.
    pub log_path: Option<String>,
    pub log_bounded: bool,
    /// Docker said the driver is `json-file`: only then is a log cut.
    pub log_json: bool,
}

/// One reading of a running container. Each part is None where the daemon
/// did not give it.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct Stats {
    pub throttling: Option<Throttling>,
    /// CPU time used since the container started, in nanoseconds.
    pub cpu_ns: Option<u64>,
    /// Memory in use now, without the page cache the kernel can drop
    /// (`usage` minus `inactive_file`, as `docker stats` shows it).
    pub memory_bytes: Option<u64>,
    /// Bytes received and sent on its networks since it started, every
    /// interface added up. A pull is not in it: the daemon makes that.
    pub network_bytes: Option<u64>,
}

/// Counted by the kernel since the container started.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Throttling {
    pub periods: u64,
    pub throttled_periods: u64,
}

impl Throttling {
    /// Held back in at least half of its periods, over at least twenty
    /// seconds of them (a period is 100 ms): the job wanted clearly more CPU
    /// than its limit, for long enough not to be a start-up spike.
    pub fn significant(&self) -> bool {
        self.periods >= 200 && self.throttled_periods * 2 >= self.periods
    }
}
