//! What a request must be before anything is done about it.

use super::*;

pub(super) fn resolve_timeout(
    requested: Option<u64>,
    settings: &Settings,
) -> Result<u64, LaunchError> {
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
pub(super) fn validate_concurrency_key(key: Option<String>) -> Result<Option<String>, LaunchError> {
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

pub(super) fn validate_callback(
    callback_url: Option<String>,
) -> Result<Option<String>, LaunchError> {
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
pub(super) fn never_fits(whole: Option<Committed>) -> Result<(), LaunchError> {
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
pub(super) fn quick(image: &str, settings: &Settings) -> bool {
    settings.quick_scripts && crate::quick::is(image)
}

/// Whether a push of `image` passes the allowlist, or needs none.
pub(crate) fn image_runs(image: &str, settings: &Settings) -> bool {
    quick(image, settings) || check_image(image, settings, false).is_ok()
}

/// The image's name and the allowlist: a container image's, or on a
/// Windows server (0.2.51) a script's address and the addresses and folders
/// it lists (`src/native.rs`).
pub(super) fn check_image(
    image: &str,
    settings: &Settings,
    skip_allowlist: bool,
) -> Result<(), LaunchError> {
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
pub(super) fn limit_cpu(
    requested: Option<f64>,
    max: Option<f64>,
) -> Result<Option<i64>, LaunchError> {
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
pub(super) const LEAST_MEMORY: i64 = if cfg!(windows) {
    1 << 20
} else {
    crate::config::MIN_JOB_MEMORY as i64
};

pub(super) fn limit_memory(
    requested: Option<i64>,
    max: Option<u64>,
) -> Result<Option<i64>, LaunchError> {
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

pub(super) fn nano_cpus(cpu: f64) -> Result<i64, LaunchError> {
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
