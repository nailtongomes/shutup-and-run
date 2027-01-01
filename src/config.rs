mod file;
mod keys;

use crate::allowlist::validate_image_name;
use crate::auth::TokenChecker;
use serde::Deserialize;
use std::collections::HashMap;
use std::net::SocketAddr;
use std::path::{Path, PathBuf};
use std::time::Duration;

pub use file::*;
pub use keys::*;

const ENV_KEYS: &[&str] = &[
    "SHUTUP_AND_RUN_CONFIG",
    "SHUTUP_AND_RUN_LISTEN",
    "SHUTUP_AND_RUN_TOKEN",
    "SHUTUP_AND_RUN_MAX_SLOTS",
    "SHUTUP_AND_RUN_ALLOWLIST",
    "SHUTUP_AND_RUN_DEFAULT_TIMEOUT_SECS",
    "SHUTUP_AND_RUN_MAX_TIMEOUT_SECS",
    "SHUTUP_AND_RUN_REAPER_INTERVAL_SECS",
    "SHUTUP_AND_RUN_DOCKER_CONFIG",
    "SHUTUP_AND_RUN_HISTORY_PATH",
    "SHUTUP_AND_RUN_HISTORY_DAYS",
    "SHUTUP_AND_RUN_PURGE_INTERVAL_SECS",
    "SHUTUP_AND_RUN_LOG_LINES",
    "SHUTUP_AND_RUN_PRUNE_INTERVAL_SECS",
    "SHUTUP_AND_RUN_HTTP",
    "SHUTUP_AND_RUN_TLS_CERT",
    "SHUTUP_AND_RUN_TLS_KEY",
    "SHUTUP_AND_RUN_AUTH_FAILURES",
    "SHUTUP_AND_RUN_BAN_HOURS",
    "SHUTUP_AND_RUN_TRUST_X_FORWARDED_FOR",
    "SHUTUP_AND_RUN_POLL_URL",
    "SHUTUP_AND_RUN_POLL_INTERVAL_SECS",
    "SHUTUP_AND_RUN_POLL_TOKEN",
    "SHUTUP_AND_RUN_REACH",
    "SHUTUP_AND_RUN_POLL_ANY_IMAGE",
    "SHUTUP_AND_RUN_WORKER_NAME",
    "SHUTUP_AND_RUN_WORKER_OS",
    "SHUTUP_AND_RUN_RESOURCE_PROFILE",
    "SHUTUP_AND_RUN_MAX_JOB_CPUS",
    "SHUTUP_AND_RUN_MAX_JOB_MEMORY",
    "SHUTUP_AND_RUN_MIN_FREE_MEMORY",
    "SHUTUP_AND_RUN_MIN_FREE_DISK",
    "SHUTUP_AND_RUN_MAX_STARTING",
    "SHUTUP_AND_RUN_MAX_JOBS_PER_KEY",
    "SHUTUP_AND_RUN_DEFAULT_JOB_SHM",
    "SHUTUP_AND_RUN_PULL_POLICY",
    "SHUTUP_AND_RUN_CLEANUP_HOURS",
    "SHUTUP_AND_RUN_SCRIPTS_DIR",
    "SHUTUP_AND_RUN_PYTHON",
];

/// This is the Windows `.exe`, where `resource_profile = "server"` is a
/// Windows server of scripts (0.2.51). In a unit test the machine is a
/// Linux server on every platform, as for `worker_os`; a test asks for the
/// Windows server with [`TEST_WINDOWS_EXE`] in the map it passes.
const WINDOWS_EXE: bool = cfg!(windows) && !cfg!(test);
/// Read from a test's own map only: [`process_env`] never reads it, and it
/// is not compiled outside the tests.
#[cfg(test)]
pub(crate) const TEST_WINDOWS_EXE: &str = "TEST_WINDOWS_EXE";

const DEFAULT_LISTEN: &str = "127.0.0.1:8787";
const DEFAULT_TIMEOUT: u64 = 3600;
const DEFAULT_MAX_TIMEOUT: u64 = 21_600;
const DEFAULT_REAPER: u64 = 2;
const DEFAULT_HISTORY: &str = "/var/lib/shutup-and-run/jobs.sqlite";

/// The history's default place: `/var/lib/shutup-and-run` on Linux, the
/// server's folder of the user's profile on Windows (0.2.51).
fn default_history() -> String {
    if WINDOWS_EXE {
        crate::native::data_dir()
            .join("jobs.sqlite")
            .to_string_lossy()
            .into_owned()
    } else {
        DEFAULT_HISTORY.to_string()
    }
}
const DEFAULT_HISTORY_DAYS: u64 = 30;
const DEFAULT_PURGE: u64 = 3600;
const DEFAULT_LOG_LINES: u64 = 200;
/// The least a machine waits between two polls, and the default. One number
/// for the service, the CLI, the page and the installers: a poll URL serves
/// many machines, and a machine set to a second or two is a flood.
pub const MIN_POLL_INTERVAL_SECS: u64 = 30;
const DEFAULT_POLL_INTERVAL: u64 = MIN_POLL_INTERVAL_SECS;

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub struct ConfigError(pub String);

#[derive(Clone, Debug)]
pub struct Settings {
    pub listen: SocketAddr,
    pub max_slots: usize,
    pub remote_max_slots: Option<usize>,
    pub allowlist: Vec<String>,
    pub default_timeout_secs: u64,
    pub max_timeout_secs: u64,
    pub reaper_interval: Duration,
    pub docker_config: Option<PathBuf>,
    pub history_path: PathBuf,
    pub history_days: u64,
    pub purge_interval: Duration,
    pub log_lines: usize,
    /// Zero disables pruning.
    pub prune_interval: Duration,
    /// Plain HTTP. Off unless set. Required only for localhost or a private network.
    pub http_plain: bool,
    pub tls_cert: Option<PathBuf>,
    pub tls_key: Option<PathBuf>,
    pub auth_failures: u32,
    pub ban_secs: u64,
    pub trust_forwarded: bool,
    /// `GET /` for a loopback peer, with no token. Off unless set.
    pub status_page: bool,
    pub token: TokenChecker,
    /// Unset means push only. The process does not call out.
    pub poll_url: Option<String>,
    pub poll_interval: Duration,
    /// The interval the config asked for, when it was under the minimum and
    /// the minimum is what runs. An old config must still start the worker.
    pub poll_interval_raised_from: Option<u64>,
    /// Bearer token for `poll_url`. Environment only, so it cannot be committed in TOML.
    pub poll_token: Option<PollToken>,
    /// Reached through the operator's relay (`src/reach.rs`, 0.2.50): the
    /// line the monitor made. config.json, or `SHUTUP_AND_RUN_REACH`.
    pub reach: Option<crate::reach::Reach>,
    /// A task from `poll_url` skips the allowlist. Push jobs never do. Needs `poll_url`.
    pub poll_any_image: bool,
    /// Sent in the poll body so one URL can serve many machines. Default: the hostname.
    pub worker_name: String,
    /// Sent in the poll body. Default: the OS this binary was built for. The
    /// Windows supervisor sets `windows` for the binary it runs inside WSL.
    pub worker_os: String,
    /// The `shared-pc` profile: the machine is someone's everyday computer,
    /// so the four limits below have defaults. Off, they are unset and zero
    /// unless the config names them.
    pub shared_pc: bool,
    /// The most CPU one job gets, and what a job that asks for none gets.
    /// None: no limit.
    pub max_job_cpus: Option<f64>,
    /// The same for memory, in bytes.
    pub max_job_memory: Option<u64>,
    /// No new job starts with less memory available than this. Zero: off.
    pub min_free_memory: u64,
    /// Where the two memory figures came from when the config does not set
    /// them: the profile's default, or half of a machine too small for it.
    /// None: the config set it, or no profile gives one.
    pub max_job_memory_default: Option<crate::resources::MemoryDefault>,
    pub min_free_memory_default: Option<crate::resources::MemoryDefault>,
    /// The same for the disk Docker writes to.
    pub min_free_disk: u64,
    /// The `server` profile: a Linux machine that only runs jobs, many at
    /// once. Like `shared_pc`, the memory limits of the jobs that have not
    /// ended add up against the machine's memory; unlike it, there is no
    /// person at it, so no safety assessment and no owner's consent.
    pub server: bool,
    /// The most jobs between acceptance and `STARTING_SECS` after their
    /// container started, so a burst does not start every browser in the
    /// same second. None: no limit.
    pub max_starting: Option<usize>,
    /// The most jobs that have not ended with the same `concurrency_key`.
    pub max_jobs_per_key: usize,
    /// `/dev/shm` of a job that names no `shm`. None: Docker's 64 MiB.
    pub default_job_shm: Option<u64>,
    /// Whether a job pulls its image: `always` (every job pulls its tag),
    /// `missing` (only an image not on the machine) or `never` (a job whose
    /// image is not here is refused, `IMAGE_NOT_PRESENT`; the server's
    /// default, whose images are prepared with `POST /v1/images/pull`).
    pub pull_policy: PullPolicy,
    /// A Windows server (0.2.51, `src/native.rs`): `resource_profile =
    /// "server"` on the Windows `.exe`, no WSL and no Docker. A job's image
    /// is a script's address, the allowlist lists addresses or folders of
    /// them, and the job is a process in a Job Object.
    pub scripts: bool,
    /// Where a Windows server keeps the scripts it fetched, in folders named
    /// after their addresses. Default: `scripts` beside the history.
    pub scripts_dir: PathBuf,
    /// The folder of a Windows server's own scripts that a job may run by
    /// name, `local:NAME` (`src/local.rs`). None: no job does.
    pub local_scripts: Option<PathBuf>,
    /// The one folder whose files the token's holder may list and take
    /// (`src/outputs.rs`, 0.4.1). None: no file leaves the machine.
    pub local_outputs: Option<PathBuf>,
    /// The token's holder may restart the machine when it is empty
    /// (`src/restart.rs`, 0.4.1). Off by default.
    pub remote_restart: bool,
    /// The program that runs a `.py` script. Default: `python`, on the PATH.
    pub python: String,
    /// Server only: when the cleanup of what no job uses runs by itself,
    /// on an idle machine. `sun 01-03` unless set.
    pub cleanup_hours: Option<crate::lending::LendHours>,
    /// A Linux server (1.0.0): the log of a container that is not a job and
    /// has no limit of its own is cut past this many bytes. None: never.
    pub container_log_limit: Option<u64>,
    /// 1.1.0: a folder for each robot whose request says `files`, None off.
    pub robot_files: Option<crate::robotfiles::Storage>,
    /// A server's (1.3.0): the same as the config says it, on or off, which
    /// is where the panel starts from.
    pub robot_files_config: Option<crate::robotfiles::Config>,
    /// Windows only: no new job starts until the person has not touched the
    /// keyboard or mouse for this many seconds. Zero: off.
    pub min_idle_secs: u64,
    /// When the machine lends itself. None: at any time.
    pub lend_hours: Option<crate::lending::LendHours>,
    /// Windows: jobs start on a metered network too. Off: they wait for
    /// another network, so a job does not spend the person's mobile data.
    pub lend_on_metered: bool,
    /// Windows: jobs start while a program is in full screen or the person
    /// presents too. Off: they wait. On for a machine no one sits at, such
    /// as a virtual machine reached by Remote Desktop.
    pub lend_on_presenting: bool,
    /// Certificate passthrough: every container of this machine gets the
    /// owner's PKCS#12 file and its password. Off unless the owner turned it
    /// on and accepted that in the config.
    pub certificate_enabled: bool,
    /// The file name the certificate was imported from. For display only.
    pub certificate_name: Option<String>,
    /// A running job's screen, when its image serves noVNC on port 6080
    /// (`src/screen.rs`): on the local page's links, to watch or control,
    /// and through the API with the token (0.2.49). Off unless set on this
    /// machine, except on a server, where it is on unless set off: no
    /// request, poll answer or API call turns it on.
    pub screen_view: bool,
    /// A push may run the light image of small scripts (0.4.10,
    /// `src/quick.rs`) with no entry on the allowlist. A server only.
    pub quick_scripts: bool,
    /// A Windows server's own desktop, through the API with the token
    /// (`src/desktop.rs`): a VNC server on this machine's loopback. Off
    /// unless set on this machine.
    pub desktop_view: bool,
    /// What the VNC server asks for. Empty: it asks for none.
    pub desktop_password: String,
    /// `desktop::PORT`; another only in a test.
    pub desktop_port: u16,
    /// Where the imported certificate and its password are kept, mode 600.
    pub certificate_dir: PathBuf,
    /// Where each job's own read-only copies live while it runs.
    pub secrets_dir: PathBuf,
    /// The JSON file this config came from. None: config.toml and environment.
    pub config_json: Option<PathBuf>,
    /// The login for the dangerous fields on the local page. Not strong:
    /// it keeps a curious person out, like a BIOS password.
    /// `en` or `pt`: the language of the hints the CLI prints.
    pub language: String,
    pub admin_user: String,
    pub admin_password: String,
    /// Set when the JSON file was unusable and an older copy or the built-in
    /// defaults are running instead. The page, status.json and the doctor show it.
    pub config_warning: Option<String>,
}

/// Outbound poll secret. Debug output is redacted.
#[derive(Clone)]
pub struct PollToken(String);

impl std::fmt::Debug for PollToken {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        f.write_str("PollToken(***)")
    }
}

impl PollToken {
    fn new(token: &str) -> Self {
        Self(token.to_string())
    }

    pub fn as_str(&self) -> &str {
        &self.0
    }
}

#[derive(Debug, Default, Deserialize)]
#[serde(deny_unknown_fields)]
struct FileConfig {
    listen: Option<String>,
    token: Option<String>,
    max_slots: Option<usize>,
    allowlist: Option<Vec<String>>,
    default_timeout_secs: Option<u64>,
    max_timeout_secs: Option<u64>,
    reaper_interval_secs: Option<u64>,
    docker_config: Option<String>,
    history_path: Option<String>,
    history_days: Option<u64>,
    purge_interval_secs: Option<u64>,
    log_lines: Option<u64>,
    prune_interval_secs: Option<u64>,
    http: Option<bool>,
    tls_cert: Option<String>,
    tls_key: Option<String>,
    auth_failures: Option<u64>,
    ban_hours: Option<u64>,
    trust_x_forwarded_for: Option<bool>,
    status_page: Option<bool>,
    poll_url: Option<String>,
    poll_interval_secs: Option<u64>,
    poll_any_image: Option<bool>,
    worker_name: Option<String>,
    worker_os: Option<String>,
    resource_profile: Option<String>,
    max_job_cpus: Option<String>,
    max_job_memory: Option<String>,
    min_free_memory: Option<String>,
    min_free_disk: Option<String>,
    max_starting: Option<u64>,
    max_jobs_per_key: Option<u64>,
    default_job_shm: Option<String>,
    pull_policy: Option<String>,
    cleanup_hours: Option<String>,
    container_log_limit: Option<String>,
    robot_files: Option<bool>,
    robot_files_dir: Option<String>,
    robot_files_max: Option<String>,
    robot_files_days: Option<u64>,
    scripts_dir: Option<String>,
    local_scripts: Option<String>,
    local_outputs: Option<String>,
    remote_restart: Option<bool>,
    python: Option<String>,
    min_idle_secs: Option<u64>,
    lend_hours: Option<String>,
    lend_on_metered: Option<bool>,
    lend_on_presenting: Option<bool>,
    certificate_enabled: Option<bool>,
    certificate_consent: Option<bool>,
    certificate_name: Option<String>,
    screen_view: Option<bool>,
    quick_scripts: Option<bool>,
    desktop_view: Option<bool>,
    desktop_password: Option<String>,
    // config.json only. config.toml refuses these.
    poll_token: Option<String>,
    reach: Option<String>,
    admin_user: Option<String>,
    language: Option<String>,
    admin_password: Option<String>,
}

impl Settings {
    /// The memory limits of the jobs that have not ended add up against the
    /// machine's memory less `min_free_memory`: on a shared PC and a server.
    pub fn commits_memory(&self) -> bool {
        self.shared_pc || self.server
    }

    /// The most finished jobs the history keeps. A server runs a thousand
    /// a day and its caller looks them up by `job_key` for a month.
    pub fn history_rows(&self) -> usize {
        if self.server {
            crate::launcher::SERVER_HISTORY_ROWS
        } else {
            crate::launcher::MAX_HISTORY_ROWS
        }
    }

    pub fn load() -> Result<Self, ConfigError> {
        let env = process_env();
        if let Some(path) = json_path(&env) {
            return Ok(Self::load_json(&path));
        }
        let toml_text = read_config_file(&env)?;
        Self::from_toml_and_env(&toml_text, &env)
    }

    /// config.json never stops the service. An unusable file falls back to
    /// the copy written by the last save, then to the built-in defaults, and
    /// the warning says which.
    pub fn load_json(path: &Path) -> Self {
        let problem = match read_json(path).and_then(|map| Self::from_json_map(&map)) {
            Ok(mut settings) => {
                settings.config_json = Some(path.to_path_buf());
                settings.certificate_dir = certificate_dir_for(path);
                return settings;
            }
            Err(err) => err.0,
        };
        let (mut settings, running) =
            match read_json(&backup_path(path)).and_then(|map| Self::from_json_map(&map)) {
                Ok(settings) => (settings, "the copy from the last save"),
                Err(_) => (
                    Self::from_json_map(&default_map())
                        .expect("the built-in defaults are a valid config"),
                    "the built-in defaults (idle)",
                ),
            };
        settings.config_json = Some(path.to_path_buf());
        settings.certificate_dir = certificate_dir_for(path);
        settings.config_warning = Some(format!(
            "{} is not usable ({problem}); running on {running}",
            path.display()
        ));
        settings
    }

    /// The whole of config.json. The same rules as config.toml, with no
    /// environment on top: the file is the one source.
    pub fn from_json_map(map: &JsonMap) -> Result<Self, ConfigError> {
        let file: FileConfig = serde_json::from_value(serde_json::Value::Object(map.clone()))
            .map_err(|err| ConfigError(format!("config.json: {err}")))?;
        let mut env = HashMap::new();
        if let Some(token) = file.poll_token.clone().filter(|t| !t.is_empty()) {
            env.insert("SHUTUP_AND_RUN_POLL_TOKEN".to_string(), token);
        }
        if let Some(reach) = file.reach.clone().filter(|r| !r.is_empty()) {
            env.insert("SHUTUP_AND_RUN_REACH".to_string(), reach);
        }
        let admin_user = file.admin_user.clone();
        let admin_password = file.admin_password.clone();
        let language = file.language.clone();
        let mut settings = Self::build(file, &env)?;
        match language.as_deref() {
            None => {}
            Some(lang @ ("en" | "pt")) => settings.language = lang.to_string(),
            Some(other) => {
                return Err(ConfigError(format!(
                    "language must be en or pt, not {other:?}"
                )))
            }
        }
        if let Some(user) = admin_user {
            settings.admin_user = validate_admin("admin_user", &user)?;
        }
        if let Some(password) = admin_password {
            settings.admin_password = validate_admin("admin_password", &password)?;
        }
        Ok(settings)
    }

    /// Only the SQLite path, for `shutup-and-run bans`. That command runs from
    /// an SSH shell, where the token in the systemd EnvironmentFile is not set,
    /// so it must not need the rest of the settings.
    pub fn history_path() -> Result<PathBuf, ConfigError> {
        let env = process_env();
        if let Some(path) = json_path(&env) {
            return Ok(Self::load_json(&path).history_path);
        }
        let toml_text = read_config_file(&env)?;
        Self::history_path_from(&toml_text, &env)
    }

    pub fn history_path_from(
        toml_text: &str,
        env: &HashMap<String, String>,
    ) -> Result<PathBuf, ConfigError> {
        let file: FileConfig = if toml_text.trim().is_empty() {
            FileConfig::default()
        } else {
            toml::from_str(toml_text).map_err(|err| ConfigError(format!("config.toml: {err}")))?
        };
        Ok(PathBuf::from(
            take_string(env, "SHUTUP_AND_RUN_HISTORY_PATH", file.history_path)
                .unwrap_or_else(default_history),
        ))
    }

    pub fn from_toml_and_env(
        toml_text: &str,
        env: &HashMap<String, String>,
    ) -> Result<Self, ConfigError> {
        let file: FileConfig = if toml_text.trim().is_empty() {
            FileConfig::default()
        } else {
            toml::from_str(toml_text).map_err(|err| ConfigError(format!("config.toml: {err}")))?
        };
        if file.poll_token.is_some()
            || file.reach.is_some()
            || file.admin_user.is_some()
            || file.admin_password.is_some()
            || file.language.is_some()
        {
            return Err(ConfigError(
                "config.toml: poll_token, reach, admin_user, admin_password and language are config.json keys. \
                 On a config.toml machine they are SHUTUP_AND_RUN_POLL_TOKEN and SHUTUP_AND_RUN_REACH."
                    .into(),
            ));
        }
        Self::build(file, env)
    }

    fn build(file: FileConfig, env: &HashMap<String, String>) -> Result<Self, ConfigError> {
        #[cfg(test)]
        let windows_exe = WINDOWS_EXE || env.contains_key(TEST_WINDOWS_EXE);
        #[cfg(not(test))]
        let windows_exe = WINDOWS_EXE;
        let listen = take_string(env, "SHUTUP_AND_RUN_LISTEN", file.listen)
            .unwrap_or_else(|| DEFAULT_LISTEN.to_string());
        let listen: SocketAddr = listen
            .parse()
            .map_err(|_| ConfigError(format!("invalid listen address: {listen}")))?;

        let token = take_string(env, "SHUTUP_AND_RUN_TOKEN", file.token).unwrap_or_default();
        if token.chars().any(|c| c.is_whitespace()) || token.len() < 16 {
            return Err(ConfigError(
                "token is missing or shorter than 16 characters. Set SHUTUP_AND_RUN_TOKEN or token in the file.".into(),
            ));
        }

        let max_slots = take_u64(
            env,
            "SHUTUP_AND_RUN_MAX_SLOTS",
            file.max_slots.map(|n| n as u64),
        )?
        .ok_or_else(|| ConfigError("max_slots is required".into()))?
            as usize;
        if !(1..=256).contains(&max_slots) {
            return Err(ConfigError("max_slots must be between 1 and 256".into()));
        }

        let poll_any_image =
            take_bool(env, "SHUTUP_AND_RUN_POLL_ANY_IMAGE", file.poll_any_image)?.unwrap_or(false);
        let allowlist = if let Some(raw) = env.get("SHUTUP_AND_RUN_ALLOWLIST") {
            split_allowlist(raw, poll_any_image)?
        } else {
            file.allowlist.unwrap_or_default()
        };
        // With poll_any_image the poll URL decides the image, so the list may be
        // empty. Then a push job has nothing to match and is refused.
        if allowlist.is_empty() && !poll_any_image {
            return Err(ConfigError(
                "allowlist is empty. List permitted images, for example ghcr.io/OWNER/selenium-worker.".into(),
            ));
        }

        let default_timeout_secs = take_u64(
            env,
            "SHUTUP_AND_RUN_DEFAULT_TIMEOUT_SECS",
            file.default_timeout_secs,
        )?
        .unwrap_or(DEFAULT_TIMEOUT);
        let max_timeout_secs = take_u64(
            env,
            "SHUTUP_AND_RUN_MAX_TIMEOUT_SECS",
            file.max_timeout_secs,
        )?
        .unwrap_or(DEFAULT_MAX_TIMEOUT);
        if default_timeout_secs == 0 || max_timeout_secs == 0 {
            return Err(ConfigError("timeouts must be greater than zero".into()));
        }
        if default_timeout_secs > max_timeout_secs {
            return Err(ConfigError(
                "default_timeout_secs cannot be greater than max_timeout_secs".into(),
            ));
        }
        if max_timeout_secs > 7 * 24 * 3600 {
            return Err(ConfigError("max_timeout_secs is above 7 days".into()));
        }

        let reaper = take_u64(
            env,
            "SHUTUP_AND_RUN_REAPER_INTERVAL_SECS",
            file.reaper_interval_secs,
        )?
        .unwrap_or(DEFAULT_REAPER);
        if !(1..=300).contains(&reaper) {
            return Err(ConfigError(
                "reaper_interval_secs must be between 1 and 300".into(),
            ));
        }

        let history_days = take_u64(env, "SHUTUP_AND_RUN_HISTORY_DAYS", file.history_days)?
            .unwrap_or(DEFAULT_HISTORY_DAYS);
        if history_days > 3650 {
            return Err(ConfigError(
                "history_days must be between 0 and 3650".into(),
            ));
        }
        let purge = take_u64(
            env,
            "SHUTUP_AND_RUN_PURGE_INTERVAL_SECS",
            file.purge_interval_secs,
        )?
        .unwrap_or(DEFAULT_PURGE);
        if !(1..=86_400).contains(&purge) {
            return Err(ConfigError(
                "purge_interval_secs must be between 1 and 86400".into(),
            ));
        }
        let log_lines =
            take_u64(env, "SHUTUP_AND_RUN_LOG_LINES", file.log_lines)?.unwrap_or(DEFAULT_LOG_LINES);
        if !(1..=5000).contains(&log_lines) {
            return Err(ConfigError("log_lines must be between 1 and 5000".into()));
        }
        let prune = take_u64(
            env,
            "SHUTUP_AND_RUN_PRUNE_INTERVAL_SECS",
            file.prune_interval_secs,
        )?
        .unwrap_or(0);
        if prune > 86_400 {
            return Err(ConfigError(
                "prune_interval_secs must be between 0 and 86400".into(),
            ));
        }

        let history_path = take_string(env, "SHUTUP_AND_RUN_HISTORY_PATH", file.history_path)
            .unwrap_or_else(default_history);
        let docker_config =
            take_string(env, "SHUTUP_AND_RUN_DOCKER_CONFIG", file.docker_config).map(PathBuf::from);

        let http_plain = take_bool(env, "SHUTUP_AND_RUN_HTTP", file.http)?.unwrap_or(false);
        let auth_failures =
            take_u64(env, "SHUTUP_AND_RUN_AUTH_FAILURES", file.auth_failures)?.unwrap_or(3);
        if !(1..=100).contains(&auth_failures) {
            return Err(ConfigError(
                "auth_failures must be between 1 and 100".into(),
            ));
        }
        let ban_hours = take_u64(env, "SHUTUP_AND_RUN_BAN_HOURS", file.ban_hours)?.unwrap_or(48);
        if !(1..=24 * 365).contains(&ban_hours) {
            return Err(ConfigError("ban_hours must be between 1 and 8760".into()));
        }
        let trust_forwarded = take_bool(
            env,
            "SHUTUP_AND_RUN_TRUST_X_FORWARDED_FOR",
            file.trust_x_forwarded_for,
        )?
        .unwrap_or(false);

        let poll_url = take_string(env, "SHUTUP_AND_RUN_POLL_URL", file.poll_url)
            .filter(|url| !url.is_empty());
        if let Some(url) = &poll_url {
            validate_poll_url(url)?;
        }

        if poll_any_image && poll_url.is_none() {
            return Err(ConfigError(
                "poll_any_image is set but poll_url is not. It only applies to tasks from poll_url.".into(),
            ));
        }
        let worker_name = match take_string(env, "SHUTUP_AND_RUN_WORKER_NAME", file.worker_name) {
            Some(name) => validate_worker_field("worker_name", &name)?,
            None => default_worker_name(),
        };
        let worker_os = match take_string(env, "SHUTUP_AND_RUN_WORKER_OS", file.worker_os) {
            Some(os) => validate_worker_field("worker_os", &os)?,
            // In a unit test the machine is a Linux server on every platform,
            // so a fixture that names no OS does not get the Windows defaults
            // (the shared-pc profile) when the tests run on Windows.
            None if cfg!(test) => "linux".to_string(),
            None => std::env::consts::OS.to_string(),
        };
        let (shared_pc, server) = match take_string(
            env,
            "SHUTUP_AND_RUN_RESOURCE_PROFILE",
            file.resource_profile,
        )
        .as_deref()
        {
            Some(PROFILE_SHARED_PC) => (true, false),
            Some(PROFILE_NONE) => (false, false),
            // A client's PC is never a server: its person comes first.
            // Inside WSL2 a Windows machine is a client's PC; the Windows
            // `.exe` itself may be a server (0.2.51), with no WSL.
            Some(PROFILE_SERVER) if worker_os == "windows" && !windows_exe => {
                return Err(ConfigError(
                    "resource_profile server is for a Linux machine that only runs jobs, not for worker_os windows inside WSL; a Windows server runs the Windows .exe itself".into(),
                ))
            }
            Some(PROFILE_SERVER) => (false, true),
            Some(other) => {
                return Err(ConfigError(format!(
                    "resource_profile must be {PROFILE_SHARED_PC}, {PROFILE_SERVER} or {PROFILE_NONE}, not {other:?}"
                )))
            }
            // A Windows machine is a client's PC. A Linux one is the owner's
            // server unless its config says otherwise.
            None => (worker_os == "windows", false),
        };
        let scripts = server && windows_exe;
        for entry in &allowlist {
            if scripts {
                crate::native::validate_entry(entry).map_err(ConfigError)?;
            } else {
                validate_image_name(entry).map_err(ConfigError)?;
            }
        }
        // The server takes pushes only: its jobs come from the orchestrator
        // that knows them, and a poll would be a second way in.
        if server && poll_url.is_some() {
            return Err(ConfigError(
                "poll_url is not for resource_profile server: a server takes pushes only (POST /v1/jobs)".into(),
            ));
        }
        let machine_memory = crate::resources::memory_total();
        let shared_memory = || crate::resources::shared_pc_memory(machine_memory);
        let shared_default = crate::resources::shared_pc_memory_default(machine_memory);
        let profile_default = |set: bool| match () {
            _ if set => None,
            _ if server => Some(crate::resources::MemoryDefault::Profile),
            _ if shared_pc => Some(shared_default),
            _ => None,
        };
        let free_memory = take_string(env, "SHUTUP_AND_RUN_MIN_FREE_MEMORY", file.min_free_memory);
        let min_free_memory_default = profile_default(free_memory.is_some());
        let min_free_memory = match free_memory {
            Some(raw) => parse_size("min_free_memory", &raw)?,
            None if scripts => crate::resources::windows_server_min_free_memory(machine_memory),
            None if server => crate::resources::server_min_free_memory(machine_memory),
            None if shared_pc => shared_memory(),
            None => 0,
        };
        let (server_cpus, server_memory) = if scripts {
            let cpus = std::thread::available_parallelism().map_or(1, |n| n.get());
            crate::resources::windows_server_job(machine_memory, cpus, max_slots, min_free_memory)
        } else {
            (
                crate::resources::SERVER_CPUS,
                crate::resources::SERVER_JOB_MEMORY,
            )
        };
        let max_job_cpus = match take_string(env, "SHUTUP_AND_RUN_MAX_JOB_CPUS", file.max_job_cpus)
        {
            Some(raw) => Some(parse_cpus(&raw)?),
            None if server => Some(server_cpus),
            None => shared_pc.then_some(crate::resources::SHARED_PC_CPUS),
        };
        let job_memory = take_string(env, "SHUTUP_AND_RUN_MAX_JOB_MEMORY", file.max_job_memory);
        let max_job_memory_default = profile_default(job_memory.is_some());
        let max_job_memory = match job_memory {
            Some(raw) => {
                let bytes = parse_size("max_job_memory", &raw)?;
                if bytes < MIN_JOB_MEMORY {
                    return Err(ConfigError(
                        "max_job_memory must be at least 6m, the least Docker gives a container: \
                         a size needs its unit, as in \"2g\" or \"1.7g\""
                            .into(),
                    ));
                }
                Some(bytes)
            }
            None if server => Some(server_memory),
            None => shared_pc.then(shared_memory),
        };
        let min_free_disk =
            match take_string(env, "SHUTUP_AND_RUN_MIN_FREE_DISK", file.min_free_disk) {
                Some(raw) => parse_size("min_free_disk", &raw)?,
                None if server => crate::resources::SERVER_MIN_DISK,
                None if shared_pc => crate::resources::SHARED_PC_MIN_DISK,
                None => 0,
            };
        let max_starting = match take_u64(env, "SHUTUP_AND_RUN_MAX_STARTING", file.max_starting)? {
            Some(n) if n > 256 => {
                return Err(ConfigError(
                    "max_starting must be between 0 (no limit) and 256".into(),
                ))
            }
            Some(0) => None,
            Some(n) => Some(n as usize),
            None => server.then_some(crate::resources::SERVER_MAX_STARTING),
        };
        let max_jobs_per_key = take_u64(
            env,
            "SHUTUP_AND_RUN_MAX_JOBS_PER_KEY",
            file.max_jobs_per_key,
        )?
        .unwrap_or(DEFAULT_JOBS_PER_KEY);
        if !(1..=256).contains(&max_jobs_per_key) {
            return Err(ConfigError(
                "max_jobs_per_key must be between 1 and 256".into(),
            ));
        }
        let default_job_shm =
            match take_string(env, "SHUTUP_AND_RUN_DEFAULT_JOB_SHM", file.default_job_shm) {
                Some(raw) => match parse_size("default_job_shm", &raw)? {
                    0 => None,
                    bytes => Some(bytes),
                },
                None => (server && !scripts).then_some(crate::resources::SERVER_JOB_SHM),
            };
        let pull_policy =
            match take_string(env, "SHUTUP_AND_RUN_PULL_POLICY", file.pull_policy).as_deref() {
                // A script is fetched again only when its server says it
                // changed: always asking is what keeps it current.
                None if scripts => PullPolicy::Always,
                None if server => PullPolicy::Never,
                None | Some(PULL_ALWAYS) => PullPolicy::Always,
                Some(PULL_MISSING) => PullPolicy::Missing,
                Some(PULL_NEVER) => PullPolicy::Never,
                Some(other) => {
                    return Err(ConfigError(format!(
                "pull_policy must be {PULL_ALWAYS}, {PULL_MISSING} or {PULL_NEVER}, not {other:?}"
            )))
                }
            };
        let cleanup_hours = match take_string(env, "SHUTUP_AND_RUN_CLEANUP_HOURS", file.cleanup_hours)
        {
            Some(_) if !server => {
                return Err(ConfigError(
                    "cleanup_hours is for resource_profile server; elsewhere the cleanup runs once a day by itself".into(),
                ))
            }
            Some(text) => Some(
                crate::lending::LendHours::parse(&text)
                    .map_err(|why| ConfigError(why.replacen("lend_hours", "cleanup_hours", 1)))?,
            ),
            None if server => Some(
                crate::lending::LendHours::parse(DEFAULT_CLEANUP_HOURS).expect("a valid window"),
            ),
            None => None,
        };
        let container_log_limit = match take_string(
            env,
            "SHUTUP_AND_RUN_CONTAINER_LOG_LIMIT",
            file.container_log_limit,
        ) {
            Some(_) if !server || scripts => {
                return Err(ConfigError(
                    "container_log_limit is for a Linux server (resource_profile server)".into(),
                ))
            }
            Some(raw) => match parse_size("container_log_limit", &raw)? {
                0 => None,
                bytes if bytes < crate::cutlogs::MIN_LIMIT => {
                    return Err(ConfigError(
                        "container_log_limit must be 0 (never) or at least 50m".into(),
                    ))
                }
                bytes => Some(bytes),
            },
            None => (server && !scripts).then_some(DEFAULT_CONTAINER_LOG_LIMIT),
        };
        let min_idle_secs =
            take_u64(env, "SHUTUP_AND_RUN_MIN_IDLE_SECS", file.min_idle_secs)?.unwrap_or(0);
        if min_idle_secs > 86_400 {
            return Err(ConfigError(
                "min_idle_secs must be between 0 and 86400".into(),
            ));
        }
        let lend_hours = take_string(env, "SHUTUP_AND_RUN_LEND_HOURS", file.lend_hours)
            .map(|text| crate::lending::LendHours::parse(&text).map_err(ConfigError))
            .transpose()?;
        let lend_on_metered =
            take_bool(env, "SHUTUP_AND_RUN_LEND_ON_METERED", file.lend_on_metered)?
                .unwrap_or(false);
        let lend_on_presenting = take_bool(
            env,
            "SHUTUP_AND_RUN_LEND_ON_PRESENTING",
            file.lend_on_presenting,
        )?
        .unwrap_or(false);
        let certificate_enabled = file.certificate_enabled.unwrap_or(false);
        if certificate_enabled && !file.certificate_consent.unwrap_or(false) {
            return Err(ConfigError(
                "certificate_enabled needs certificate_consent = true: every container this \
                 machine runs would get the certificate and its password. Turn it on with \
                 `shutup-and-run certificate set`, which asks for that consent."
                    .into(),
            ));
        }
        let certificate_name = file
            .certificate_name
            .map(|name| validate_worker_field("certificate_name", &name.replace(' ', "_")))
            .transpose()?;
        let poll_interval_secs = match take_u64(
            env,
            "SHUTUP_AND_RUN_POLL_INTERVAL_SECS",
            file.poll_interval_secs,
        )? {
            Some(value) => {
                if !(1..=3600).contains(&value) {
                    return Err(ConfigError(format!(
                        "poll_interval_secs must be between {MIN_POLL_INTERVAL_SECS} and 3600"
                    )));
                }
                value
            }
            None => DEFAULT_POLL_INTERVAL,
        };
        // Loading never refuses a value that used to be allowed: the worker
        // runs on the minimum and says so. Writing one is refused, in save_json.
        let poll_interval_raised_from =
            (poll_interval_secs < MIN_POLL_INTERVAL_SECS).then_some(poll_interval_secs);
        let poll_interval_secs = poll_interval_secs.max(MIN_POLL_INTERVAL_SECS);
        // The token is not a TOML field. deny_unknown_fields rejects `poll_token` in the file.
        // When poll_url is unset the variable is ignored, so a stray value does not change startup.
        let poll_token = if poll_url.is_some() {
            match env
                .get("SHUTUP_AND_RUN_POLL_TOKEN")
                .map(String::as_str)
                .filter(|value| !value.is_empty())
            {
                Some(raw) => {
                    if raw.chars().any(|c| c.is_whitespace()) || raw.len() < 16 {
                        return Err(ConfigError(
                            "SHUTUP_AND_RUN_POLL_TOKEN must be at least 16 characters and contain no whitespace".into(),
                        ));
                    }
                    Some(PollToken::new(raw))
                }
                None => None,
            }
        } else {
            None
        };

        // A secret like the poll token: never in the error.
        let reach = match env
            .get("SHUTUP_AND_RUN_REACH")
            .map(|raw| raw.trim())
            .filter(|raw| !raw.is_empty())
        {
            Some(raw) => Some(crate::reach::parse(raw).map_err(ConfigError)?),
            None => None,
        };
        // A machine reached from outside runs only jobs: a client's PC
        // dials out to lend, never to be reached.
        if reach.is_some() && !server {
            return Err(ConfigError(
                "reach is for resource_profile server: a server reached through the relay".into(),
            ));
        }

        let history_dir = Path::new(&history_path)
            .parent()
            .map(Path::to_path_buf)
            .unwrap_or_default();
        let scripts_dir = take_string(env, "SHUTUP_AND_RUN_SCRIPTS_DIR", file.scripts_dir);
        let python = take_string(env, "SHUTUP_AND_RUN_PYTHON", file.python);
        let local_scripts = take_string(env, "SHUTUP_AND_RUN_LOCAL_SCRIPTS", file.local_scripts);
        if !scripts && (scripts_dir.is_some() || python.is_some() || local_scripts.is_some()) {
            return Err(ConfigError(
                "scripts_dir, local_scripts and python are for a Windows server: resource_profile server on the Windows .exe".into(),
            ));
        }
        if python
            .as_deref()
            .is_some_and(|p| p.trim().is_empty() || p.contains('\n'))
        {
            return Err(ConfigError(
                "python names the program that runs a .py script".into(),
            ));
        }
        let local_scripts = local_scripts
            .map(|text| crate::local::folder(&text))
            .transpose()
            .map_err(ConfigError)?;
        // On from the start (1.4.0): the restart itself refuses while a job
        // runs, and when Windows would not sign in by itself.
        let remote_restart = file.remote_restart.unwrap_or(scripts);
        if !scripts && (file.local_outputs.is_some() || remote_restart) {
            return Err(ConfigError(
                "local_outputs and remote_restart are for a Windows server: resource_profile server on the Windows .exe".into(),
            ));
        }
        let local_outputs = file
            .local_outputs
            .map(|text| crate::local::folder_of("local_outputs", &text))
            .transpose()
            .map_err(ConfigError)?;
        // The token and the jobs' history are never a file to download:
        // neither from above the server's folder nor from inside it. A link,
        // or a config kept elsewhere, is seen when a file is asked for.
        let within = |folder: &Path| {
            let text = |path: &Path| path.to_string_lossy().replace('\\', "/").to_lowercase();
            let (own, folder) = (text(&history_dir), text(folder));
            !own.is_empty()
                && (Path::new(&own).starts_with(&folder) || Path::new(&folder).starts_with(&own))
        };
        if local_outputs.as_deref().is_some_and(within) {
            return Err(ConfigError(
                "local_outputs holds the server's own files, or is inside their folder: name one with only what the scripts leave".into(),
            ));
        }
        let robot_files_config = robot_files(
            server,
            file.robot_files,
            file.robot_files_dir.as_deref(),
            file.robot_files_max.as_deref(),
            file.robot_files_days,
        )?;
        let robot_files = robot_files_config.as_ref().and_then(|c| c.in_force());
        if robot_files.as_ref().is_some_and(|s| within(&s.dir)) {
            return Err(ConfigError(
                "robot_files_dir holds the server's own files, or is inside their folder: name another one".into(),
            ));
        }
        if file.quick_scripts == Some(true) && !server {
            return Err(ConfigError(
                "quick_scripts is for resource_profile server: small scripts asked for by the web panel".into(),
            ));
        }
        let desktop_view = file.desktop_view.unwrap_or(false);
        let desktop_password = file.desktop_password.unwrap_or_default();
        if !scripts && (desktop_view || !desktop_password.is_empty()) {
            return Err(ConfigError(
                "desktop_view and desktop_password are for a Windows server: resource_profile server on the Windows .exe".into(),
            ));
        }
        if desktop_password.len() > crate::desktop::PASSWORD_MAX
            || !desktop_password.bytes().all(|b| b.is_ascii_graphic())
        {
            return Err(ConfigError(
                "desktop_password is the VNC server's: at most 8 letters, digits or signs, the most VNC takes".into(),
            ));
        }
        Ok(Settings {
            listen,
            max_slots,
            remote_max_slots: None,
            allowlist,
            default_timeout_secs,
            max_timeout_secs,
            reaper_interval: Duration::from_secs(reaper),
            docker_config,
            history_path: PathBuf::from(&history_path),
            history_days,
            purge_interval: Duration::from_secs(purge),
            log_lines: log_lines as usize,
            prune_interval: Duration::from_secs(prune),
            http_plain,
            tls_cert: take_string(env, "SHUTUP_AND_RUN_TLS_CERT", file.tls_cert).map(PathBuf::from),
            tls_key: take_string(env, "SHUTUP_AND_RUN_TLS_KEY", file.tls_key).map(PathBuf::from),
            auth_failures: auth_failures as u32,
            ban_secs: ban_hours.saturating_mul(3600),
            trust_forwarded,
            status_page: take_bool(env, "SHUTUP_AND_RUN_STATUS_PAGE", file.status_page)?
                .unwrap_or(false),
            token: TokenChecker::new(&token),
            poll_url,
            poll_interval: Duration::from_secs(poll_interval_secs),
            poll_interval_raised_from,
            poll_token,
            reach,
            poll_any_image,
            worker_name,
            worker_os,
            shared_pc,
            max_job_cpus,
            max_job_memory,
            min_free_memory,
            max_job_memory_default,
            min_free_memory_default,
            min_free_disk,
            server,
            max_starting,
            max_jobs_per_key: max_jobs_per_key as usize,
            default_job_shm,
            pull_policy,
            cleanup_hours,
            container_log_limit,
            robot_files,
            robot_files_config,
            scripts,
            local_scripts,
            local_outputs,
            remote_restart,
            scripts_dir: scripts_dir
                .map(PathBuf::from)
                .unwrap_or_else(|| history_dir.join("scripts")),
            python: python.unwrap_or_else(|| "python".to_string()),
            min_idle_secs,
            lend_hours,
            lend_on_metered,
            lend_on_presenting,
            certificate_enabled,
            certificate_name,
            // A server is the owner's: its jobs' screens are his to take.
            // A script has no screen of ours to show.
            screen_view: file.screen_view.unwrap_or(server && !scripts),
            quick_scripts: file.quick_scripts.unwrap_or(server),
            desktop_view,
            desktop_password,
            desktop_port: crate::desktop::PORT,
            certificate_dir: PathBuf::from(CERTIFICATE_DIR),
            secrets_dir: default_secrets_dir(&history_dir),
            config_json: None,
            admin_user: DEFAULT_ADMIN.to_string(),
            admin_password: DEFAULT_ADMIN.to_string(),
            language: "en".to_string(),
            config_warning: None,
        })
    }
}

/// The robots' folders. What is written is checked with `robot_files` off
/// too: it is not found to be wrong on the day it is turned on.
fn robot_files(
    server: bool,
    on: Option<bool>,
    dir: Option<&str>,
    max: Option<&str>,
    days: Option<u64>,
) -> Result<Option<crate::robotfiles::Config>, ConfigError> {
    use crate::robotfiles as files;
    let named = dir.is_some() || max.is_some() || days.is_some();
    if !server {
        return match on == Some(true) || named {
            true => Err(ConfigError(
                "robot_files is for resource_profile server: folders for the robots it runs".into(),
            )),
            false => Ok(None),
        };
    }
    let text = dir.unwrap_or(files::DEFAULT_DIR);
    let dir = crate::local::folder_of("robot_files_dir", text).map_err(ConfigError)?;
    // In a container's mount a `:` ends the path.
    if cfg!(not(windows)) && text.contains(':') {
        return Err(ConfigError("robot_files_dir cannot have a ':'".into()));
    }
    // On from the start since 1.3.0, with the least there is. A machine that
    // turned it on by itself, before, keeps the part of the disk it had.
    let max = match (max, on) {
        (Some(text), _) => files::Share::parse(text).map_err(ConfigError)?,
        (None, None) => files::Share::Bytes(files::MIN_LIMIT),
        (None, Some(_)) => files::Share::Percent(files::DEFAULT_PERCENT),
    };
    let days = days.unwrap_or(files::DEFAULT_DAYS);
    if days > files::MAX_DAYS {
        return Err(ConfigError(
            "robot_files_days is at most 3650; 0 keeps every file".into(),
        ));
    }
    let on = on.unwrap_or(true);
    let storage = files::Storage { dir, max, days };
    Ok(Some(files::Config { on, storage }))
}

// ---------------------------------------------------------------------------
// config.json: one local file that the CLI and the local page read and write.

pub type JsonMap = serde_json::Map<String, serde_json::Value>;

pub const JSON_DEFAULT: &str = "/etc/shutup-and-run/config.json";
const TOML_DEFAULT: &str = "/etc/shutup-and-run/config.toml";
/// The login of the local page until `config set admin_password` changes it.
pub const DEFAULT_ADMIN: &str = "admin";
pub const MASK: &str = "***";
/// The imported certificate lives beside the config, never in it.
pub const CERTIFICATE_DIR: &str = "/etc/shutup-and-run/certificate";

/// `/run` is memory on a systemd machine and in WSL, so a job's copy of the
/// password does not reach the disk. Elsewhere it goes beside the history.
fn default_secrets_dir(history_dir: &Path) -> PathBuf {
    if Path::new("/run").is_dir() {
        PathBuf::from("/run/shutup-and-run/jobs")
    } else {
        history_dir.join("job-secrets")
    }
}

pub const PROFILE_SHARED_PC: &str = "shared-pc";
pub const PROFILE_NONE: &str = "none";
pub const PROFILE_SERVER: &str = "server";
pub const PULL_ALWAYS: &str = "always";
pub const PULL_MISSING: &str = "missing";
pub const PULL_NEVER: &str = "never";
/// When a server cleans up by itself: every 12 hours from one in the morning
/// (1.0.0), on its own clock.
pub const DEFAULT_CLEANUP_HOURS: &str = "01-02; 13-14";
/// The log of another container that nothing bounds is cut past this size.
pub const DEFAULT_CONTAINER_LOG_LIMIT: u64 = 500 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum PullPolicy {
    Always,
    Missing,
    Never,
}

impl PullPolicy {
    pub fn name(self) -> &'static str {
        match self {
            Self::Always => PULL_ALWAYS,
            Self::Missing => PULL_MISSING,
            Self::Never => PULL_NEVER,
        }
    }
}

/// Jobs that have not ended with the same `concurrency_key`, by default.
const DEFAULT_JOBS_PER_KEY: u64 = 2;
/// Docker refuses a container with less.
pub(crate) const MIN_JOB_MEMORY: u64 = 6 * 1024 * 1024;
/// The keys that hold a size (`parse_size`).
const SIZE_KEYS: [&str; 4] = [
    "max_job_memory",
    "min_free_memory",
    "min_free_disk",
    "default_job_shm",
];

/// `1`, `0.5`, `2`: CPUs, as `docker run --cpus` counts them.
fn parse_cpus(raw: &str) -> Result<f64, ConfigError> {
    match raw.trim().parse::<f64>() {
        Ok(cpus) if cpus.is_finite() && (0.01..=128.0).contains(&cpus) => Ok(cpus),
        _ => Err(ConfigError(format!(
            "max_job_cpus must be a number from 0.01 to 128, not {raw:?}"
        ))),
    }
}

/// `2g`, `512m`, or `0`.
pub(crate) fn parse_size(key: &str, raw: &str) -> Result<u64, ConfigError> {
    if raw.trim() == "0" {
        return Ok(0);
    }
    crate::bytesize::parse_qty(raw)
        .map(|bytes| bytes as u64)
        .map_err(|err| ConfigError(format!("{key} must be a size like 2g or 512m: {err}")))
}

fn validate_admin(key: &str, value: &str) -> Result<String, ConfigError> {
    if value.is_empty() || value.len() > 64 || value.chars().any(|c| c.is_control() || c == ':') {
        return Err(ConfigError(format!(
            "{key} must be 1 to 64 characters with no colon"
        )));
    }
    Ok(value.to_string())
}

fn process_env() -> HashMap<String, String> {
    let mut env = HashMap::new();
    for key in ENV_KEYS {
        if let Ok(value) = std::env::var(key) {
            env.insert((*key).to_string(), value);
        }
    }
    // A Windows server keeps its config.json in the user's profile (0.2.51).
    if cfg!(windows) && !env.contains_key("SHUTUP_AND_RUN_CONFIG") {
        let native = crate::native::config_path();
        if native.exists() {
            env.insert(
                "SHUTUP_AND_RUN_CONFIG".to_string(),
                native.to_string_lossy().into_owned(),
            );
        }
    }
    env
}

fn validate_poll_url(url: &str) -> Result<(), ConfigError> {
    if url.len() > 2048 || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err(ConfigError("poll_url is invalid".into()));
    }
    let parsed = reqwest::Url::parse(url).map_err(|_| ConfigError("poll_url is invalid".into()))?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err(ConfigError("poll_url must be http or https".into()));
    }
    if parsed.host_str().is_none() {
        return Err(ConfigError("poll_url is invalid".into()));
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err(ConfigError(
            "poll_url must not embed credentials. Set SHUTUP_AND_RUN_POLL_TOKEN.".into(),
        ));
    }
    Ok(())
}

fn read_config_file(env: &HashMap<String, String>) -> Result<String, ConfigError> {
    if let Some(path) = env.get("SHUTUP_AND_RUN_CONFIG") {
        return std::fs::read_to_string(path)
            .map_err(|err| ConfigError(format!("could not read {path}: {err}")));
    }
    let default = Path::new("/etc/shutup-and-run/config.toml");
    if default.exists() {
        return std::fs::read_to_string(default)
            .map_err(|err| ConfigError(format!("could not read {}: {err}", default.display())));
    }
    Ok(String::new())
}

fn take_string(env: &HashMap<String, String>, key: &str, file: Option<String>) -> Option<String> {
    env.get(key)
        .filter(|value| !value.is_empty())
        .cloned()
        .or(file)
}

fn take_bool(
    env: &HashMap<String, String>,
    key: &str,
    file: Option<bool>,
) -> Result<Option<bool>, ConfigError> {
    if let Some(raw) = env.get(key) {
        return match raw.trim().to_ascii_lowercase().as_str() {
            "1" | "true" | "yes" => Ok(Some(true)),
            "0" | "false" | "no" => Ok(Some(false)),
            _ => Err(ConfigError(format!("{key} must be true or false"))),
        };
    }
    Ok(file)
}

fn take_u64(
    env: &HashMap<String, String>,
    key: &str,
    file: Option<u64>,
) -> Result<Option<u64>, ConfigError> {
    if let Some(raw) = env.get(key) {
        if raw.is_empty() {
            return Err(ConfigError(format!("{key} is empty")));
        }
        let value = raw
            .parse::<u64>()
            .map_err(|_| ConfigError(format!("{key} is not an integer")))?;
        return Ok(Some(value));
    }
    Ok(file)
}

fn split_allowlist(raw: &str, may_be_empty: bool) -> Result<Vec<String>, ConfigError> {
    let items: Vec<String> = raw
        .split(',')
        .map(|s| s.trim().to_string())
        .filter(|s| !s.is_empty())
        .collect();
    if items.is_empty() && !may_be_empty {
        return Err(ConfigError("SHUTUP_AND_RUN_ALLOWLIST is empty".into()));
    }
    Ok(items)
}

/// `worker_name` and `worker_os` travel in the poll body. Printable ASCII, no
/// spaces, at most 64 characters, so a server can log and compare them as is.
fn validate_worker_field(key: &str, value: &str) -> Result<String, ConfigError> {
    let value = value.trim();
    if value.is_empty()
        || value.len() > 64
        || !value
            .chars()
            .all(|c| c.is_ascii_graphic() && c != '"' && c != '\\')
    {
        return Err(ConfigError(format!(
            "{key} must be 1 to 64 printable ASCII characters with no spaces or quotes"
        )));
    }
    Ok(value.to_string())
}

/// The machine's hostname, read without a crate. Inside WSL this is the
/// Windows computer name. `unknown` when nothing answers.
fn default_worker_name() -> String {
    let from_env = ["HOSTNAME", "COMPUTERNAME"]
        .iter()
        .find_map(|key| std::env::var(key).ok())
        .filter(|value| !value.trim().is_empty());
    let raw = from_env
        .or_else(|| std::fs::read_to_string("/etc/hostname").ok())
        .unwrap_or_default();
    let cleaned: String = raw
        .trim()
        .chars()
        .filter(|c| c.is_ascii_graphic() && *c != '"' && *c != '\\')
        .take(64)
        .collect();
    if cleaned.is_empty() {
        "unknown".to_string()
    } else {
        cleaned
    }
}

#[cfg(test)]
mod tests;
