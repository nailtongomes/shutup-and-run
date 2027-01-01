//! Optional pull. When `poll_url` is unset this module does nothing.
//! Nothing-to-do and errors are logged. They never stop the process.
//!
//! The poll body names the worker, so one URL can serve many machines. The
//! answer is a task, or a `manifest_url` that is fetched once and must then
//! be a task. The manifest is the same JSON as `POST /v1/jobs`.

use crate::api::launch_request_from_value;
use crate::launcher::{JobSource, LaunchOutcome, LaunchRequest, Launcher};
use serde_json::Value;
use std::sync::Arc;
use std::time::Duration;

const POLL_TIMEOUT: Duration = Duration::from_secs(10);
const BACKOFF_CAP: Duration = Duration::from_secs(300);
const MAX_POLL_BODY: usize = 64 * 1024;
/// The least time between two polls, whatever woke the poller.
const REPOLL_GAP: Duration = Duration::from_secs(1);

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub(crate) enum PollOutcome {
    Idle,
    Started,
    Existing,
    Rejected,
}

#[derive(Debug, thiserror::Error)]
#[error("{0}")]
pub(crate) struct PollError(String);

/// What a poll answer, or a manifest, turned out to be.
#[derive(Debug)]
pub(crate) enum Answer {
    Nothing,
    Task(Box<LaunchRequest>),
    /// Only a poll answer may carry this. A manifest that does is rejected.
    Manifest(String),
}

pub fn spawn_poller(launcher: Arc<Launcher>) {
    let Some(url) = launcher.settings().poll_url.clone() else {
        return;
    };
    if launcher.settings().poll_token.is_none() {
        tracing::warn!(
            "SHUTUP_AND_RUN_POLL_TOKEN is unset; the poll request has no Authorization header"
        );
    }
    let interval = launcher.settings().poll_interval;
    let host = reqwest::Url::parse(&url)
        .ok()
        .and_then(|parsed| parsed.host_str().map(str::to_string))
        .unwrap_or_else(|| "unknown".to_string());
    let client = match client() {
        Ok(client) => client,
        Err(err) => {
            tracing::warn!(error = %err, "poll client; pull mode is off");
            return;
        }
    };
    tracing::info!(%host, interval_secs = interval.as_secs(), "pull mode on");
    crate::alive::keep("polling", move || {
        turns(launcher.clone(), client.clone(), interval)
    });
}

async fn turns(launcher: Arc<Launcher>, client: reqwest::Client, interval: Duration) {
    // Double the wait up to 5 minutes. After a failure each machine adds
    // up to a quarter more at random, so a fleet whose poll URL was down
    // does not come back on the same second; once it succeeds, each
    // keeps polling from where it landed, spread out.
    let mut wait = interval;
    loop {
        let failed = match poll_once(&launcher, &client).await {
            Ok(_) => {
                launcher.set_poll_error(None);
                false
            }
            Err(err) => {
                tracing::warn!(error = %err, "poll");
                launcher.set_poll_error(Some(err.to_string()));
                true
            }
        };
        wait = next_wait(wait, interval, failed);
        let pause = if failed {
            spread(wait, random_u64())
        } else {
            wait
        };
        rest(&launcher, pause, failed).await;
    }
}

/// The pause between two polls: `wait`, cut short when a job ends, since
/// that is when a slot is free and the queue may have the next task. Every
/// poll that follows is an ordinary one: an empty answer (204) is followed
/// by the whole interval again, so this cannot spin. After a failed poll
/// (429 included) nothing cuts the backoff short.
pub(crate) async fn rest(launcher: &Launcher, wait: Duration, failed: bool) {
    if failed {
        tokio::time::sleep(wait).await;
        return;
    }
    tokio::select! {
        _ = tokio::time::sleep(wait) => {}
        _ = launcher.job_ended() => {
            tracing::debug!("a job ended: polling now");
            tokio::time::sleep(REPOLL_GAP.min(wait)).await;
        }
    }
}

/// `wait` plus up to a quarter of it, from `roll`. Never less than `wait`,
/// so never under the minimum interval.
pub(crate) fn spread(wait: Duration, roll: u64) -> Duration {
    let quarter = (wait.as_millis() / 4).min(u64::MAX as u128) as u64;
    wait + Duration::from_millis(roll % (quarter + 1))
}

/// A random number from the standard library's per-process hash seed and
/// the clock: enough to keep machines apart, no crate for it.
fn random_u64() -> u64 {
    use std::hash::{BuildHasher, Hasher};
    let mut hasher = std::collections::hash_map::RandomState::new().build_hasher();
    hasher.write_u128(
        std::time::SystemTime::now()
            .duration_since(std::time::UNIX_EPOCH)
            .map(|d| d.as_nanos())
            .unwrap_or(0),
    );
    hasher.finish()
}

pub(crate) fn client() -> Result<reqwest::Client, String> {
    reqwest::Client::builder()
        .timeout(POLL_TIMEOUT)
        .redirect(reqwest::redirect::Policy::none())
        .build()
        .map_err(|err| err.to_string())
}

/// `failed` doubles `current` up to 300 seconds, or `interval` when that is longer.
/// A success (or a skip) passes `failed = false` and returns `interval`.
pub(crate) fn next_wait(current: Duration, interval: Duration, failed: bool) -> Duration {
    if !failed {
        return interval;
    }
    let cap = BACKOFF_CAP.max(interval);
    current.saturating_mul(2).clamp(interval, cap)
}

pub(crate) async fn poll_once(
    launcher: &Arc<Launcher>,
    client: &reqwest::Client,
) -> Result<PollOutcome, PollError> {
    let Some(url) = launcher.settings().poll_url.clone() else {
        return Ok(PollOutcome::Idle);
    };
    // In managed mode the machine takes no job, so it asks for none.
    if launcher
        .managed_mode()
        .map_err(|err| PollError(err.to_string()))?
    {
        tracing::debug!("poll skipped: managed mode");
        return Ok(PollOutcome::Idle);
    }
    // The slot check only decides whether to ask. launch() checks again.
    // A refused task is not stored. An accepted one is, even when the image
    // then fails to pull, which matches POST /v1/jobs.
    let slots = launcher
        .slots()
        .await
        .map_err(|err| PollError(err.to_string()))?;
    if slots.draining || slots.free == 0 {
        tracing::debug!(free = slots.free, draining = slots.draining, "poll skipped");
        return Ok(PollOutcome::Idle);
    }
    // Do not ask for a task the machine could not start: a task that was
    // handed out and then refused here is lost to the server.
    // The same for a PC whose owner is using it (`min_idle_secs`).
    if let Some(why) = launcher.waiting_for() {
        tracing::debug!(%why, "poll skipped");
        return Ok(PollOutcome::Idle);
    }
    // `max_starting` jobs are starting: a task now would only wait its turn.
    if launcher.starts_full() {
        tracing::debug!("poll skipped: max_starting jobs are starting");
        return Ok(PollOutcome::Idle);
    }

    let settings = launcher.settings();
    let mut request = client
        .post(&url)
        .header(reqwest::header::ACCEPT, "application/json")
        .json(&poll_body(settings, slots.free));
    if let Some(token) = settings.poll_token.as_ref() {
        request = request.bearer_auth(token.as_str());
    }
    // The error is kept in status.json and the log: without the URL, whose
    // query pairs the machine with a person.
    let response = request.send().await.map_err(|err| {
        launcher.note_poll("error");
        PollError(err.without_url().to_string())
    })?;
    let status = response.status();
    if status == reqwest::StatusCode::NO_CONTENT {
        tracing::debug!("poll: nothing to do");
        launcher.note_poll("nothing");
        return Ok(PollOutcome::Idle);
    }
    launcher.note_poll(match status.as_u16() {
        200 => "answered",
        401 | 403 => "not_approved",
        _ => "error",
    });
    let bytes = read_capped(response).await?;
    if status == reqwest::StatusCode::UNAUTHORIZED || status == reqwest::StatusCode::FORBIDDEN {
        // The server decides which machines it serves. Until it approves this
        // one, keep asking, slowly: the caller backs off up to five minutes.
        return Err(PollError(format!(
            "poll returned {status}: the poll URL has not approved this machine"
        )));
    }
    if status != reqwest::StatusCode::OK {
        return Err(PollError(format!("poll returned {status}")));
    }
    let answer = match answer_from_body(&bytes, true) {
        Ok(answer) => answer,
        Err(err) => {
            tracing::warn!(error = %err, "poll task rejected");
            launcher.note_poll("task_rejected");
            return Ok(PollOutcome::Rejected);
        }
    };
    let task = match answer {
        Answer::Nothing => {
            tracing::debug!("poll: nothing to do");
            launcher.note_poll("nothing");
            return Ok(PollOutcome::Idle);
        }
        Answer::Task(task) => *task,
        Answer::Manifest(manifest_url) => {
            match fetch_manifest(launcher, client, &manifest_url).await {
                Ok(Some(task)) => task,
                Ok(None) => {
                    tracing::warn!("manifest rejected: it holds no task");
                    launcher.note_poll("task_rejected");
                    return Ok(PollOutcome::Rejected);
                }
                Err(err) => {
                    tracing::warn!(error = %err, "manifest rejected");
                    launcher.note_poll("task_rejected");
                    return Ok(PollOutcome::Rejected);
                }
            }
        }
    };
    let outcome = match launcher.launch_from(task, JobSource::Poll).await {
        Ok(LaunchOutcome::Created(job)) => {
            tracing::info!(id = %job.id, image = %job.image, "poll started a job");
            PollOutcome::Started
        }
        Ok(LaunchOutcome::Existing(job)) => {
            tracing::info!(id = %job.id, "poll task already recorded");
            PollOutcome::Existing
        }
        Err(err) => {
            tracing::warn!(error = %err, "poll task rejected");
            PollOutcome::Rejected
        }
    };
    launcher.note_poll(match outcome {
        PollOutcome::Rejected => "task_rejected",
        _ => "task",
    });
    Ok(outcome)
}

async fn read_capped(mut response: reqwest::Response) -> Result<Vec<u8>, PollError> {
    let mut body = Vec::new();
    loop {
        match response.chunk().await {
            Ok(Some(chunk)) => {
                if body.len().saturating_add(chunk.len()) > MAX_POLL_BODY {
                    return Err(PollError("poll response is too large".into()));
                }
                body.extend_from_slice(&chunk);
            }
            Ok(None) => return Ok(body),
            Err(err) => return Err(PollError(err.without_url().to_string())),
        }
    }
}

/// The poll request body: who is asking and what the machine could lend, so
/// the server can decide whether its queue may serve this machine at all.
/// `free_slots` is what the server may hand out now. `cpus` and
/// `memory_bytes` are what this process sees, which on Windows is the WSL2
/// VM. There is no address here: the server reads the public one from the
/// connection, which the machine cannot make up.
pub(crate) fn poll_body(settings: &crate::config::Settings, free_slots: usize) -> Value {
    serde_json::json!({
        "worker": settings.worker_name,
        "os": settings.worker_os,
        "arch": std::env::consts::ARCH,
        "version": env!("CARGO_PKG_VERSION"),
        "max_slots": settings.max_slots,
        "free_slots": free_slots,
        "cpus": std::thread::available_parallelism().map(|n| n.get()).ok(),
        "memory_bytes": crate::resources::memory_total(),
    })
}

/// A poll answer: nothing, a task, or `{"manifest_url": "..."}`. A manifest body
/// goes through the same parse with `allow_manifest = false`, so a manifest
/// cannot point at another manifest.
pub(crate) fn answer_from_body(bytes: &[u8], allow_manifest: bool) -> Result<Answer, String> {
    if bytes.iter().all(u8::is_ascii_whitespace) {
        return Ok(Answer::Nothing);
    }
    let value: Value =
        serde_json::from_slice(bytes).map_err(|_| "poll response is not JSON".to_string())?;
    let task = |value: Value| {
        launch_request_from_value(value)
            .map(|task| Answer::Task(Box::new(task)))
            .map_err(|_| "poll task is invalid".to_string())
    };
    match value {
        Value::Null => Ok(Answer::Nothing),
        Value::Object(map) if map.is_empty() => Ok(Answer::Nothing),
        Value::Object(mut map) if map.contains_key("manifest_url") => {
            if !allow_manifest {
                return Err("a manifest cannot point at another manifest".into());
            }
            if map.len() != 1 {
                return Err("poll manifest response has extra fields".into());
            }
            match map.remove("manifest_url") {
                Some(Value::Null) => Ok(Answer::Nothing),
                Some(Value::String(url)) => {
                    validate_manifest_url(&url)?;
                    Ok(Answer::Manifest(url))
                }
                _ => Err("manifest_url is not a string".into()),
            }
        }
        Value::Object(mut map) if map.contains_key("task") => {
            if map.len() != 1 {
                return Err("poll task response has extra fields".into());
            }
            match map.remove("task") {
                Some(Value::Null) => Ok(Answer::Nothing),
                Some(value) => task(value),
                None => Err("poll task is invalid".into()),
            }
        }
        other => task(other),
    }
}

fn validate_manifest_url(url: &str) -> Result<(), String> {
    if url.len() > 2048 || url.chars().any(|c| c.is_whitespace() || c.is_control()) {
        return Err("manifest_url is invalid".into());
    }
    let parsed = reqwest::Url::parse(url).map_err(|_| "manifest_url is invalid".to_string())?;
    if parsed.scheme() != "http" && parsed.scheme() != "https" {
        return Err("manifest_url must be http or https".into());
    }
    if parsed.host_str().is_none() {
        return Err("manifest_url is invalid".into());
    }
    if !parsed.username().is_empty() || parsed.password().is_some() {
        return Err("manifest_url must not embed credentials".into());
    }
    Ok(())
}

/// The poll token goes with the manifest request only when the manifest is on
/// the same scheme, host and port as `poll_url`. A manifest on object storage
/// or a CDN is fetched without it, so the token does not land in a third
/// party's access log.
pub(crate) fn same_origin(poll_url: &str, manifest_url: &str) -> bool {
    let (Ok(a), Ok(b)) = (
        reqwest::Url::parse(poll_url),
        reqwest::Url::parse(manifest_url),
    ) else {
        return false;
    };
    a.scheme() == b.scheme()
        && a.host_str().map(str::to_ascii_lowercase) == b.host_str().map(str::to_ascii_lowercase)
        && a.port_or_known_default() == b.port_or_known_default()
}

/// GET the manifest: same client, same 64 KiB cap, no redirects, and the
/// same validation as a task offered inline.
async fn fetch_manifest(
    launcher: &Arc<Launcher>,
    client: &reqwest::Client,
    manifest_url: &str,
) -> Result<Option<LaunchRequest>, PollError> {
    let settings = launcher.settings();
    let mut request = client
        .get(manifest_url)
        .header(reqwest::header::ACCEPT, "application/json");
    let with_token = settings
        .poll_url
        .as_deref()
        .is_some_and(|poll_url| same_origin(poll_url, manifest_url));
    if let (true, Some(token)) = (with_token, settings.poll_token.as_ref()) {
        request = request.bearer_auth(token.as_str());
    }
    let response = request
        .send()
        .await
        .map_err(|err| PollError(err.to_string()))?;
    let status = response.status();
    let bytes = read_capped(response).await?;
    if status != reqwest::StatusCode::OK {
        return Err(PollError(format!("manifest returned {status}")));
    }
    match answer_from_body(&bytes, false).map_err(PollError)? {
        Answer::Nothing => Ok(None),
        Answer::Task(task) => Ok(Some(*task)),
        Answer::Manifest(_) => Err(PollError(
            "a manifest cannot point at another manifest".into(),
        )),
    }
}

#[cfg(test)]
mod tests;
