//! Bounded server-only bookkeeping. No job bodies, identities or logs enter
//! the hourly series or maintenance report.
use super::*;
use serde::{Deserialize, Serialize};
use std::collections::{BTreeMap, VecDeque};
use std::sync::Mutex as Sync;
use std::time::{Instant, SystemTime};

const STATE: &str = "worker_health_v1";
const WEEK: i64 = 168;
const OVERDUE: i64 = 8 * 86400;

#[derive(Default)]
pub(super) struct Worker {
    data: Arc<Sync<History>>,
    /// The user's temporary folders on a Windows server; none elsewhere.
    places: std::sync::OnceLock<crate::temp::Places>,
    // Bounded stripes keep duplicate events and the janitor off the same
    // container until the winner has written the log. Never hold a slot here.
    finishes: [Mutex<()>; 32],
    sweep: Mutex<()>,
    pub(super) captured: AtomicU64,
    pub(super) truncated: AtomicU64,
    pub(super) read_errors: AtomicU64,
    pub(super) write_errors: AtomicU64,
    removal_errors: AtomicU64,
    pub(super) generation: AtomicU64,
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct History {
    db_bytes: Option<u64>,
    suggested: Option<u64>,
    coverage: u64,
    since: i64,
    last_success: Option<i64>,
    attempts: VecDeque<Value>,
    missed: u64,
    window: bool,
    completed: bool,
    /// The `cleanup_hours` it runs on, and since when: a window that opened
    /// before that was not missed.
    hours_text: String,
    hours_since: i64,
    /// When an image with no tag was first seen with no container.
    untagged: BTreeMap<String, i64>,
    /// The last logs that were cut, the newest first.
    cuts: VecDeque<Value>,
    failures: u64,
    reclaimed: u64,
    light_removed: u64,
    logs_bytes: Option<u64>,
    log_files: Option<u64>,
    storage_at: Option<i64>,
    hours: BTreeMap<i64, Hour>,
    #[serde(skip)]
    temp_days: Option<u64>,
    #[serde(skip)]
    last_sample: i64,
    #[serde(skip)]
    last_save: i64,
    #[serde(skip)]
    persistence_failed: bool,
}

impl Worker {
    pub(super) fn load(store: &Store, server: bool, now: i64) -> Self {
        let worker = Self::default();
        if server {
            let mut d = worker.data.lock().expect("worker");
            if let Ok(Some(raw)) = store.meta(STATE) {
                *d = serde_json::from_str(&raw).unwrap_or_default();
            }
            if d.since == 0 {
                d.since = now;
                d.last_success = store.cleanup().ok().flatten().map(|c| c.at);
            }
            d.trim(now);
            if let Some(last) = d.attempts.front_mut().filter(|v| v["status"] == "running") {
                last["status"] = json!("interrupted");
                d.failures += 1;
            }
            for swept in d.sweeping() {
                swept["status"] = json!("interrupted");
            }
        }
        worker
    }

    pub(super) fn finish(&self, id: &str) -> &Mutex<()> {
        use std::hash::{DefaultHasher, Hash, Hasher};
        let mut hash = DefaultHasher::new();
        id.hash(&mut hash);
        &self.finishes[hash.finish() as usize % self.finishes.len()]
    }

    pub(super) fn brief(&self, now: i64, settings: &Settings) -> Value {
        self.data.lock().expect("worker").brief(now, settings)
    }
}

impl History {
    fn trim(&mut self, now: i64) {
        let hour = now.div_euclid(3600);
        self.hours.retain(|h, _| *h > hour - WEEK && *h <= hour);
    }
    /// What the attempts say of a pass over the temporary folders that has
    /// not ended.
    fn sweeping(&mut self) -> impl Iterator<Item = &mut Value> {
        self.attempts
            .iter_mut()
            .filter_map(|v| v.get_mut("temp"))
            .filter(|temp| temp["status"] == "running")
    }
    fn save(&mut self, store: &Store, now: i64) {
        self.last_save = now;
        self.persistence_failed = serde_json::to_string(self)
            .ok()
            .is_none_or(|raw| store.worker_meta(STATE, &raw).is_err());
        if self.persistence_failed {
            tracing::warn!("worker health checkpoint unavailable");
        }
    }
    fn brief(&self, now: i64, settings: &Settings) -> Value {
        let last = self.attempts.front();
        let status =
            last.and_then(|v| v["status"].as_str())
                .unwrap_or(if self.last_success.is_some() {
                    "success"
                } else {
                    "never"
                });
        let mut codes = Vec::new();
        if settings.cleanup_hours.is_none() {
            codes.push("CLEANUP_DISABLED");
        } else {
            if self.missed > 0 {
                codes.push("CLEANUP_WINDOW_MISSED");
            }
            if now - self.last_success.unwrap_or(self.since) >= OVERDUE {
                codes.push(if self.last_success.is_some() {
                    "CLEANUP_OVERDUE"
                } else {
                    "CLEANUP_NEVER_COMPLETED"
                });
            }
        }
        match status {
            "partial" => codes.push("CLEANUP_PARTIAL"),
            "failed" | "interrupted" => codes.push("CLEANUP_FAILED"),
            _ => {}
        }
        if self.persistence_failed {
            codes.push("CHECKPOINT_FAILED");
        }
        json!({"status":status,"last_attempt":last,"last_success":self.last_success,
            "last_success_age_secs":self.last_success.map(|at|(now-at).max(0)),
            "missed_windows":self.missed,"findings":codes,"light_removed":self.light_removed,
            "temp_days":self.temp_days,
            "log_limit_bytes":settings.container_log_limit,"last_cut":self.cuts.front()})
    }
}

impl Launcher {
    pub(crate) async fn remember_pull(&self, image: &str) {
        if !self.settings.server {
            return;
        }
        if let Ok(Some(id)) = self.runtime.local_image_id(image).await {
            let _ = self.store.worker_meta(&format!("pull:{image}"), &id);
        }
    }

    pub(super) async fn remove_finished(&self, id: &str) {
        if !self.settings.server {
            let _ = self.runtime.remove(id).await;
            return;
        }
        if self.runtime.remove_stopped(id).await.is_err() {
            self.worker.removal_errors.fetch_add(1, Ordering::Relaxed);
            tracing::warn!("could not remove finished job");
        }
    }

    async fn sweep_stopped(&self, cleaned: &mut Cleaned) -> Result<(), LaunchError> {
        for id in self.runtime.list_stopped().await.map_err(unavailable)? {
            let Ok(_guard) = self.worker.finish(&id).try_lock() else {
                continue;
            };
            if self
                .store
                .get(&id)
                .map_err(store_err)?
                .is_none_or(|j| !j.is_finished())
            {
                continue;
            }
            match self.runtime.remove_stopped(&id).await {
                Ok(true) => cleaned.containers += 1,
                Ok(false) => {}
                Err(_) => {
                    cleaned.errors += 1;
                    self.worker.removal_errors.fetch_add(1, Ordering::Relaxed);
                }
            }
        }
        Ok(())
    }

    pub(super) async fn light_sweep(&self) -> Result<usize, LaunchError> {
        let Ok(_pass) = self.worker.sweep.try_lock() else {
            return Ok(0);
        };
        let mut result = Cleaned::default();
        self.sweep_stopped(&mut result).await?;
        self.worker.data.lock().expect("worker").light_removed += result.containers;
        Ok(result.containers as usize)
    }

    /// Under twice `min_free_disk`: where the doctor warns, before jobs are
    /// refused.
    fn disk_near_minimum(&self) -> bool {
        let floor = self.settings.min_free_disk;
        let free = self.read_machine().inner.disk_free;
        floor > 0 && free.is_some_and(|free| free < floor.saturating_mul(2))
    }

    async fn server_images(&self, cleaned: &mut Cleaned) -> Result<(), LaunchError> {
        let days = match self.disk_near_minimum() {
            true => UNUSED_DAYS_LOW_DISK,
            false => UNUSED_DAYS,
        };
        let cutoff = cleaned.at - days * 86400;
        let old = self.store.images_unused_since(cutoff).map_err(store_err)?;
        if old.is_empty() {
            return Ok(());
        }
        let mut protected = HashSet::new();
        let mut kept = self.store.repeat_images().map_err(store_err)?;
        // An app that is off has no container to say its image is used.
        kept.extend(self.apps.images().into_iter().map(|(_, image)| image));
        kept.extend(self.apps.exact_images());
        for name in kept {
            if let Some(id) = self
                .runtime
                .local_image_id(&name)
                .await
                .map_err(unavailable)?
            {
                protected.insert(id);
            }
            protected.insert(name);
        }
        for name in old {
            // Jobs go on starting: one image at a time under the slot lock,
            // where a job writes that it uses its image before it needs it.
            let _guard = self.slots.lock().await;
            if self.upgrading() {
                return Ok(());
            }
            let pulling = self
                .prepares
                .lock()
                .expect("prepares")
                .get(&name)
                .is_some_and(|p| p.state == "pulling");
            let still = self.store.images_unused_since(cutoff).map_err(store_err)?;
            if pulling || !still.contains(&name) {
                continue;
            }
            // An old name alone is insufficient: its tag may have moved or
            // the image may have been supplied by another service.
            let key = format!("pull:{name}");
            let Some(id) = self.store.meta(&key).map_err(store_err)? else {
                cleaned.protected_images += 1;
                continue;
            };
            if protected.contains(&name) || protected.contains(&id) {
                cleaned.protected_images += 1;
                continue;
            }
            match self.runtime.image_in_use(&name).await {
                Ok(false) => {}
                Ok(true) => {
                    cleaned.protected_images += 1;
                    continue;
                }
                Err(_) => {
                    cleaned.errors += 1;
                    continue;
                }
            }
            match self.runtime.local_image_id(&name).await {
                Ok(Some(current)) if current == id => {}
                Ok(_) => {
                    cleaned.protected_images += 1;
                    continue;
                }
                Err(_) => {
                    cleaned.errors += 1;
                    continue;
                }
            }
            if self.runtime.remove_image(&name).await.is_err() {
                cleaned.errors += 1;
                continue;
            }
            cleaned.images += 1;
            self.seen_images.lock().await.remove(&name);
            self.worker.generation.fetch_add(1, Ordering::Release);
            self.store.forget_image(&name).map_err(store_err)?;
        }
        Ok(())
    }

    /// Images with no tag and no container, once seen so for
    /// [`UNTAGGED_DAYS`]. One a job or a repeat names by its digest has no
    /// tag either: it goes with the images of the jobs, not here.
    async fn untagged_images(&self, cleaned: &mut Cleaned) -> Result<(), LaunchError> {
        let now = self.runtime.untagged_images().await.map_err(unavailable)?;
        let gone: Vec<String> = {
            let mut d = self.worker.data.lock().expect("worker");
            d.untagged.retain(|id, _| now.contains(id));
            for id in now {
                d.untagged.entry(id).or_insert(cleaned.at);
            }
            let cutoff = cleaned.at - UNTAGGED_DAYS * 86400;
            let old = d.untagged.iter().filter(|(_, since)| **since <= cutoff);
            old.map(|(id, _)| id.clone()).collect()
        };
        if gone.is_empty() {
            return Ok(());
        }
        let mut names = self
            .store
            .images_unused_since(i64::MAX)
            .map_err(store_err)?;
        names.extend(self.store.repeat_images().map_err(store_err)?);
        let mut ours = HashSet::new();
        for name in names.iter().filter(|name| name.contains('@')) {
            let id = self.runtime.local_image_id(name).await;
            ours.extend(id.map_err(unavailable)?);
        }
        for id in gone {
            let _guard = self.slots.lock().await;
            if self.upgrading() {
                return Ok(());
            }
            // Docker refuses one that something uses after all: it stays.
            if ours.contains(&id) || self.runtime.remove_image(&id).await.is_err() {
                cleaned.protected_images += 1;
                continue;
            }
            cleaned.untagged += 1;
            self.worker
                .data
                .lock()
                .expect("worker")
                .untagged
                .remove(&id);
        }
        Ok(())
    }

    /// Frees all but the end of the logs of the other containers that nothing
    /// bounds and that passed `container_log_limit` ([`crate::cutlogs`]). How many.
    pub async fn cut_logs(&self) -> Result<usize, LaunchError> {
        let Some(limit) = self.settings.container_log_limit else {
            return Ok(0);
        };
        let list = self.runtime.containers().await.map_err(unavailable)?;
        let keep = crate::cutlogs::dir(&self.settings.history_path);
        let now = self.now();
        let done = tokio::task::spawn_blocking(move || {
            crate::cutlogs::purge(&keep, SystemTime::now());
            let mut done = Vec::new();
            for c in list {
                let Some(path) = c.log_path.filter(|_| c.log_json && !c.log_bounded) else {
                    continue;
                };
                let name = crate::diagnostics::clean(&c.name);
                match crate::cutlogs::cut(path.as_ref(), &c.id, limit, &keep, now) {
                    Ok(None) => {}
                    Ok(Some(cut)) => done.push((name, crate::diagnostics::clean(&c.image), cut)),
                    Err(err) => tracing::warn!(container = %name, error = %err, "log not cut"),
                }
            }
            done
        })
        .await
        .map_err(|e| LaunchError::Unavailable(e.to_string()))?;
        if done.is_empty() {
            return Ok(0);
        }
        let mut d = self.worker.data.lock().expect("worker");
        for (container, image, cut) in &done {
            tracing::warn!(
                %container,
                freed = %crate::resources::human(cut.freed),
                kept = cut.kept,
                "a log with no limit was cut"
            );
            d.reclaimed = d.reclaimed.saturating_add(cut.freed);
            d.cuts
                .push_front(json!({"at":now,"container":container,"image":image,
                "before_bytes":cut.before,"freed_bytes":cut.freed,"kept":cut.kept}));
        }
        d.cuts.truncate(30);
        d.save(&self.store, now);
        Ok(done.len())
    }

    /// The cleanup also takes these folders from now on (a Windows server).
    pub fn also_clean(&self, places: crate::temp::Places) {
        if places.is_empty() {
            return;
        }
        self.worker.data.lock().expect("worker").temp_days = Some(crate::temp::KEEP_DAYS);
        let _ = self.worker.places.set(places);
    }

    /// Starts the pass over the temporary folders, which can take minutes:
    /// apart, holding no slot, so jobs start meanwhile. `at` is the attempt
    /// it belongs to. One at a time: a second only waits for the first.
    fn sweep_temp(&self, history: &mut History, at: i64) -> Option<crate::temp::Swept> {
        let places = self.worker.places.get()?.clone();
        let running = crate::temp::Swept {
            status: "running",
            ..Default::default()
        };
        if history.sweeping().next().is_some() {
            return Some(running);
        }
        let (data, store, now) = (self.worker.data.clone(), self.store.clone(), self.now());
        tokio::task::spawn_blocking(move || {
            let swept = crate::temp::Swept {
                status: "success",
                ..places.sweep(SystemTime::now())
            };
            tracing::info!(
                removed = swept.removed,
                freed_bytes = swept.freed_bytes,
                in_use = swept.in_use,
                "temporary folders cleaned"
            );
            let mut d = data.lock().expect("worker");
            for entry in d.sweeping() {
                *entry = json!(swept);
            }
            d.reclaimed = d.reclaimed.saturating_add(swept.freed_bytes);
            d.save(&store, now);
            if let Ok(Some(last)) = store.cleanup() {
                if last.at == at {
                    let _ = store.set_cleanup(&crate::store::Cleanup {
                        freed_bytes: last.freed_bytes.saturating_add(swept.freed_bytes),
                        ..last
                    });
                }
            }
        });
        Some(running)
    }

    pub async fn clean_now(&self) -> Result<Cleaned, LaunchError> {
        self.clean_server("manual").await
    }

    /// One pass. Jobs run and start meanwhile: nothing one uses is taken.
    async fn clean_server(&self, trigger: &'static str) -> Result<Cleaned, LaunchError> {
        let _pass = self.worker.sweep.lock().await;
        if self.upgrading() {
            return Err(LaunchError::Draining);
        }
        let now = self.now();
        let start = Instant::now();
        let mut result = Cleaned {
            at: now,
            trigger,
            status: "running",
            ..Cleaned::default()
        };
        {
            let mut d = self.worker.data.lock().expect("worker");
            d.attempts.push_front(json!(result));
            d.attempts.truncate(30);
            d.save(&self.store, now);
        }
        let disk = crate::resources::disk_path(&self.settings.history_path);
        let before = crate::resources::disk_free(&disk);
        let pass = async {
            self.sweep_stopped(&mut result).await?;
            self.server_images(&mut result).await?;
            self.untagged_images(&mut result).await
        }
        .await;
        self.scan_logs(&mut result);
        result.robot_files = self.clean_files().await;
        result.freed_bytes = crate::resources::disk_free(&disk)
            .zip(before)
            .map_or(0, |(a, b)| a.saturating_sub(b));
        result.duration_ms = start.elapsed().as_millis() as u64;
        result.status = if pass.is_err() {
            result.errors += 1;
            "failed"
        } else if result.errors > 0 {
            "partial"
        } else {
            "success"
        };
        let mut d = self.worker.data.lock().expect("worker");
        if pass.is_ok() {
            result.temp = self.sweep_temp(&mut d, now);
        }
        d.reclaimed = d.reclaimed.saturating_add(result.freed_bytes);
        if result.errors == 0 {
            d.last_success = Some(now);
            d.completed = true;
            d.missed = 0;
        } else {
            d.failures += 1;
        }
        d.attempts[0] = json!(result);
        d.save(&self.store, now);
        pass?;
        if d.persistence_failed {
            return Err(LaunchError::Unavailable(
                "maintenance record unavailable".into(),
            ));
        }
        if result.errors > 0 {
            return Ok(result);
        }
        self.store
            .set_cleanup(&crate::store::Cleanup {
                at: now,
                images: result.images + result.untagged,
                freed_bytes: result.freed_bytes,
            })
            .map_err(store_err)?;
        Ok(result)
    }

    /// The pass that is due: once per opening of `cleanup_hours`, made up
    /// when the server was off then, and at any time for a disk near its
    /// minimum.
    pub async fn cleanup_if_due(&self) -> Result<Option<Cleaned>, LaunchError> {
        let Some(hours) = &self.settings.cleanup_hours else {
            return Ok(None);
        };
        let now = self.now();
        let offset = crate::lending::offset_secs(None, now);
        let allowed = hours.allows(crate::lending::Local::at(now, offset));
        let opened = hours.secs_since_open(now + offset).map(|secs| now - secs);
        let done = self.store.cleanup().map_err(store_err)?.map(|c| c.at);
        let low = self.disk_near_minimum();
        let due = {
            let mut d = self.worker.data.lock().expect("worker");
            if d.hours_text != hours.text {
                d.hours_text = hours.text.clone();
                d.hours_since = now;
                d.save(&self.store, now);
            }
            if d.window != allowed {
                if !allowed && !d.completed {
                    d.missed += 1;
                }
                d.window = allowed;
                d.completed = false;
                d.save(&self.store, now);
            }
            let after = |at: i64| done.is_none_or(|done| done < at);
            let due = match opened {
                Some(at) if allowed => after(at) || after(now - CLEANUP_ROUND_SECS + 1),
                Some(at) => at >= d.hours_since && after(at),
                None => after(now - CLEANUP_ROUND_SECS + 1),
            };
            d.completed |= allowed && !due;
            // A pass that did not succeed is tried again, but does not
            // hammer Docker; nor does a disk that stays low.
            let last = d.attempts.front();
            let recent = last
                .and_then(|v| v["at"].as_i64())
                .is_some_and(|at| now - at < CLEANUP_AGAIN_SECS);
            let failed = last.is_some_and(|v| v["status"] != "success");
            let low_done = d.attempts.iter().any(|v| {
                v["trigger"] == "low_disk"
                    && v["at"]
                        .as_i64()
                        .is_some_and(|at| now - at < CLEANUP_AGAIN_SECS)
            });
            match (due, low) {
                (_, true) if !low_done => Some("low_disk"),
                (true, _) if !(recent && failed) => Some("automatic"),
                _ => None,
            }
        };
        match due {
            Some(trigger) => self.clean_server(trigger).await.map(Some),
            None => Ok(None),
        }
    }
}

#[derive(Default, Serialize, Deserialize)]
#[serde(default)]
struct Hour {
    samples: u64,
    slots_sum: u64,
    slots_peak: u64,
    capacity_min: Option<u64>,
    capacity_max: u64,
    full: u64,
    memory_min: Option<u64>,
    committed_peak: u64,
    disk_min: Option<u64>,
    load_sum: f64,
    load_peak: f64,
    cores_sum: f64,
    cores_peak: f64,
    cpu_samples: u64,
    started: u64,
    completed: u64,
    application_failures: u64,
    cancelled: u64,
    start_failed: u64,
    timeouts: u64,
    oom: u64,
    no_slots: u64,
    memory_refusals: u64,
    disk_refusals: u64,
    pressure: u64,
}

fn minimum(a: &mut Option<u64>, b: u64) {
    *a = Some(a.map_or(b, |n| n.min(b)));
}

impl History {
    fn hour(&mut self, now: i64) -> &mut Hour {
        let key = now.div_euclid(3600);
        if !self.hours.contains_key(&key) {
            self.trim(now);
        }
        self.hours.entry(key).or_default()
    }
}

impl Worker {
    fn event(&self, now: i64, f: impl FnOnce(&mut Hour)) {
        f(self.data.lock().expect("worker").hour(now));
    }
    pub(super) fn refusal(&self, now: i64, reason: &str) {
        self.event(now, |h| match reason {
            "no_slots" => h.no_slots += 1,
            "low_memory" | "memory_committed" => h.memory_refusals += 1,
            "low_disk" => h.disk_refusals += 1,
            _ => {}
        });
    }
    pub(super) fn started(&self, now: i64) {
        self.event(now, |h| h.started += 1);
    }
    pub(super) fn ended(&self, now: i64, job: &JobRecord) {
        self.event(now, |h| {
            h.completed += 1;
            if job.oom_killed {
                h.oom += 1;
                return;
            }
            match job.reason.as_deref() {
                Some(REASON_TIMEOUT) => h.timeouts += 1,
                Some(REASON_LAUNCHER) => h.cancelled += 1,
                Some(REASON_START_FAILED) => h.start_failed += 1,
                Some(REASON_EXITED) if job.exit_code != Some(0) => h.application_failures += 1,
                _ => {}
            }
        });
    }
    pub(super) fn metrics(&self, out: &mut String) {
        use std::fmt::Write;
        let d = self.data.lock().expect("worker");
        for (name, value) in [
            (
                "cleanup_last_success_timestamp_seconds",
                d.last_success.map(|v| v.max(0) as u64),
            ),
            ("cleanup_failures_total", Some(d.failures)),
            ("cleanup_missed_windows", Some(d.missed)),
            ("cleanup_reclaimed_bytes_total", Some(d.reclaimed)),
            (
                "container_removal_failures_total",
                Some(self.removal_errors.load(Ordering::Relaxed)),
            ),
            (
                "job_log_write_failures_total",
                Some(self.write_errors.load(Ordering::Relaxed)),
            ),
            (
                "job_log_read_failures_total",
                Some(self.read_errors.load(Ordering::Relaxed)),
            ),
            (
                "job_logs_captured_total",
                Some(self.captured.load(Ordering::Relaxed)),
            ),
            (
                "job_logs_truncated_total",
                Some(self.truncated.load(Ordering::Relaxed)),
            ),
            ("job_logs_bytes", d.logs_bytes),
            ("history_database_bytes", d.db_bytes),
            ("slots_suggested", d.suggested),
            ("capacity_sample_coverage_percent", Some(d.coverage)),
        ] {
            if let Some(v) = value {
                let kind = if name.ends_with("_total") {
                    "counter"
                } else {
                    "gauge"
                };
                let _ = writeln!(
                    out,
                    "# TYPE shutup_and_run_{name} {kind}\nshutup_and_run_{name} {v}"
                );
            }
        }
    }
}

impl Launcher {
    pub(super) fn scan_logs(&self, cleaned: &mut Cleaned) {
        let path = &self.settings.history_path;
        let mut bytes = 0;
        let mut files = 0;
        let now = SystemTime::now();
        let scan = || -> std::io::Result<std::fs::ReadDir> {
            std::fs::read_dir(crate::joblogs::dir(path))
        };
        let before = cleaned.errors;
        match scan() {
            Err(e) if e.kind() == std::io::ErrorKind::NotFound => {}
            Err(_) => cleaned.errors += 1,
            Ok(entries) => {
                for entry in entries {
                    let Ok(entry) = entry else {
                        cleaned.errors += 1;
                        continue;
                    };
                    let name = entry.file_name();
                    let Some(id) = name.to_str().and_then(|s| {
                        s.strip_suffix(".log")
                            .or_else(|| s.strip_suffix(".log.tmp"))
                    }) else {
                        continue;
                    };
                    if !matches!(id.len(), 32 | 64) || !valid_container_id(id) {
                        continue;
                    }
                    let Ok(m) = entry.metadata() else {
                        cleaned.errors += 1;
                        continue;
                    };
                    if !m.is_file() {
                        continue;
                    }
                    if m.modified()
                        .ok()
                        .and_then(|t| now.duration_since(t).ok())
                        .is_some_and(|a| a.as_secs() > crate::joblogs::KEEP_SECS)
                    {
                        if std::fs::remove_file(entry.path()).is_ok() {
                            cleaned.logs += 1;
                            continue;
                        }
                        cleaned.errors += 1;
                    }
                    bytes += m.len();
                    files += 1;
                }
            }
        }
        let mut d = self.worker.data.lock().expect("worker");
        d.storage_at = Some(self.now());
        d.logs_bytes = (before == cleaned.errors).then_some(bytes);
        d.log_files = (before == cleaned.errors).then_some(files);
        d.db_bytes = std::fs::metadata(path).ok().map(|m| m.len());
    }

    pub(super) fn sample_worker(&self, used: usize, cpu_delta: Option<u64>) {
        let now = self.now();
        let machine = self.read_machine().inner;
        let settings = self.effective();
        let slots = self.job_slots();
        let (Ok(committed), Some(mem), Some(disk), Some(load), Some(cpus)) = (
            self.store.committed_memory(),
            machine.memory_available,
            machine.disk_free,
            // A Windows server has no load: the processors in use, in cores.
            machine.load1.or_else(|| self.usage.busy_cores()),
            machine.cpus,
        ) else {
            return;
        };
        let active = !self.draining().unwrap_or(true) && !self.upgrading();
        let slots = slots as u64;
        let used = used as u64;
        let mut d = self.worker.data.lock().expect("worker");
        let elapsed = now - d.last_sample;
        if (0..THROTTLE_SAMPLE_SECS as i64).contains(&elapsed) {
            return;
        }
        d.last_sample = now;
        let h = d.hour(now);
        h.samples += 1;
        h.slots_sum += used;
        h.slots_peak = h.slots_peak.max(used);
        minimum(&mut h.capacity_min, slots);
        h.capacity_max = h.capacity_max.max(slots);
        h.full += u64::from(active && used >= slots);
        minimum(&mut h.memory_min, mem);
        minimum(&mut h.disk_min, disk);
        h.committed_peak = h.committed_peak.max(committed);
        h.load_sum += load;
        h.load_peak = h.load_peak.max(load);
        if let Some(ns) = cpu_delta.filter(|_| (1..=90).contains(&elapsed)) {
            let cores = ns as f64 / 1e9 / elapsed as f64;
            h.cores_sum += cores;
            h.cores_peak = h.cores_peak.max(cores);
            h.cpu_samples += 1;
        }
        h.pressure += u64::from(
            load >= cpus as f64
                || mem < settings.min_free_memory
                || disk < self.settings.min_free_disk,
        );
        if now - d.last_save >= 600 || d.last_save == 0 {
            let plan = d.plan(
                &settings,
                slots,
                cpus,
                machine.memory_total.unwrap_or(0),
                active,
            );
            d.coverage = plan["coverage_percent"].as_u64().unwrap_or(0);
            d.suggested = plan["suggested_max_slots"].as_u64();
            d.db_bytes = std::fs::metadata(&self.settings.history_path)
                .ok()
                .map(|m| m.len());
            d.save(&self.store, now);
        }
    }

    pub(crate) fn worker_report(&self, capacity: &Value, machine: &Value) -> Value {
        let now = self.now();
        let mut d = self.worker.data.lock().expect("worker");
        d.trim(now);
        let maintenance = d.brief(now, &self.settings);
        let mut findings = maintenance["findings"]
            .as_array()
            .cloned()
            .unwrap_or_default();
        let inodes = crate::resources::free_inodes(&crate::resources::disk_path(
            &self.settings.history_path,
        ));
        let critical =
            capacity["used"].is_null() || !machine["shortage"].is_null() || inodes == Some(0);
        if capacity["used"].is_null() {
            findings.push(json!("DOCKER_UNAVAILABLE"));
        }
        if !machine["shortage"].is_null() {
            findings.push(json!("RESOURCE_SHORTAGE"));
        }
        if inodes.is_some_and(|n| n < 1000) {
            findings.push(json!("INODES_LOW"));
        }
        if self.worker.removal_errors.load(Ordering::Relaxed) > 0 {
            findings.push(json!("CONTAINER_REMOVAL_ERRORS"));
        }
        if self.worker.read_errors.load(Ordering::Relaxed)
            + self.worker.write_errors.load(Ordering::Relaxed)
            > 0
        {
            findings.push(json!("LOG_CAPTURE_ERRORS"));
        }
        let days = d.disk_days(self.settings.min_free_disk);
        let active = !critical
            && inodes.is_none_or(|n| n >= 1000)
            && days.is_none_or(|n| n > 7)
            && capacity["draining"] == false
            && !self.upgrading()
            && !d.persistence_failed;
        let plan = d.plan(
            &self.effective(),
            capacity["effective_max_slots"].as_u64().unwrap_or(0),
            machine["cpus"].as_u64().unwrap_or(0),
            machine["memory_total_bytes"].as_u64().unwrap_or(0),
            active,
        );
        if days.is_some_and(|n| n <= 7) {
            findings.push(json!("DISK_DECLINING"));
        }
        if plan["decision"] == "REVIEW_CAPACITY" {
            findings.push(json!("REVIEW_CAPACITY"));
        }
        let status = if critical {
            "critical"
        } else if !findings.is_empty() {
            "warning"
        } else if plan["decision"] == "INSUFFICIENT_DATA" {
            "insufficient_data"
        } else {
            "healthy"
        };
        json!({"status":status,"evaluated_at":now,"uptime_secs":(now-self.started_at()).max(0),
            "findings":findings,"maintenance":maintenance,"history":d.attempts,"cuts":d.cuts,
            "storage":{"database_bytes":d.db_bytes,"logs_bytes":d.logs_bytes,"log_files":d.log_files,
                "logs_measured_at":d.storage_at,"free_inodes":inodes,"days_to_minimum":days},
            "week":plan})
    }
}

impl History {
    // Use daily lows. Reclaiming space or missing observations breaks the
    // trend, so one large download cannot extrapolate a week of growth.
    fn disk_days(&self, floor: u64) -> Option<u64> {
        let mut days = BTreeMap::<i64, (u64, u64)>::new();
        for (at, h) in &self.hours {
            if let Some(free) = h.disk_min {
                let e = days.entry(at.div_euclid(24)).or_insert((free, 0));
                e.0 = e.0.min(free);
                e.1 += h.samples;
            }
        }
        let lows: Vec<_> = days
            .into_iter()
            .filter(|(_, (_, n))| *n >= 12 * 120)
            .collect();
        if lows.len() < 5
            || !lows
                .windows(2)
                .all(|w| w[0].0 + 1 == w[1].0 && w[0].1 .0 > w[1].1 .0)
        {
            return None;
        }
        let end = lows.last()?.1 .0;
        let rate = (lows[0].1 .0 - end) / (lows.len() as u64 - 1);
        (rate >= 1024 * 1024).then(|| end.saturating_sub(floor) / rate)
    }

    fn plan(&self, s: &Settings, current: u64, cpus: u64, total: u64, active: bool) -> Value {
        let rows = self.hours.values();
        let sum = |f: fn(&Hour) -> u64| rows.clone().map(f).sum::<u64>();
        let samples = sum(|h| h.samples);
        let coverage = (samples * 100 / (WEEK as u64 * 3600 / THROTTLE_SAMPLE_SECS)).min(100);
        let days = self
            .hours
            .iter()
            .filter(|(_, h)| h.samples > 0)
            .map(|(t, _)| t.div_euclid(24))
            .collect::<HashSet<_>>()
            .len();
        let stable = rows
            .clone()
            .filter(|h| h.samples > 0)
            .all(|h| h.capacity_min == Some(current) && h.capacity_max == current);
        let mem = rows.clone().filter_map(|h| h.memory_min).min();
        let disk = rows.clone().filter_map(|h| h.disk_min).min();
        let cpu_samples = sum(|h| h.cpu_samples);
        let cpu = rows.clone().map(|h| h.cores_sum).sum::<f64>() / cpu_samples.max(1) as f64;
        let peak = rows.clone().map(|h| h.committed_peak).max().unwrap_or(0);
        let pressure = sum(|h| h.pressure);
        let demand = sum(|h| h.no_slots) > 0 || sum(|h| h.full) * 10 >= samples;
        let per = s.max_job_memory.unwrap_or(0);
        let fit_cpu = s
            .max_job_cpus
            .filter(|v| *v > 0.)
            .map_or(0, |v| (cpus as f64 / v) as u64);
        let fit = total
            .saturating_sub(s.min_free_memory)
            .checked_div(per)
            .unwrap_or(0)
            .min(fit_cpu)
            .min(s.remote_max_slots.unwrap_or(256) as u64)
            .min(current + current / 4);
        let room = mem
            .unwrap_or(0)
            .saturating_sub(s.min_free_memory)
            .min(total.saturating_sub(s.min_free_memory).saturating_sub(peak));
        let next = fit.min(current + room.checked_div(per).unwrap_or(0));
        let decision = if sum(|h| h.oom + h.memory_refusals + h.disk_refusals) > 0
            || (samples > 0 && pressure * 20 >= samples)
        {
            "REVIEW_CAPACITY"
        } else if coverage < 80
            || days < 5
            || !stable
            || cpu_samples * 5 < samples * 4
            || cpus == 0
            || total == 0
        {
            "INSUFFICIENT_DATA"
        } else if active
            && demand
            && next > current
            && pressure == 0
            && cpu < cpus as f64 * 0.7
            && disk.is_some_and(|n| n > s.min_free_disk)
        {
            "INCREASE_RECOMMENDED"
        } else {
            "KEEP_CURRENT"
        };
        json!({"decision":decision,"suggested_max_slots":(decision=="INCREASE_RECOMMENDED").then_some(next),
        "coverage_percent":coverage,"days":days,"samples":samples,"stable_slots":stable,
        "slots_used_avg":(samples>0).then(||sum(|h|h.slots_sum) as f64/samples as f64),
        "slots_peak":rows.clone().map(|h|h.slots_peak).max(),"full_samples":sum(|h|h.full),
        "memory_min_bytes":mem,"committed_peak_bytes":peak,"disk_min_bytes":disk,
        "load_avg":(samples>0).then(||rows.clone().map(|h|h.load_sum).sum::<f64>()/samples as f64),
        "load_max":rows.clone().map(|h|h.load_peak).reduce(f64::max),
        "cpu_cores_avg":(cpu_samples>0).then_some(cpu),"cpu_cores_peak":rows.clone().map(|h|h.cores_peak).reduce(f64::max),
        "no_slots":sum(|h|h.no_slots),"memory_refusals":sum(|h|h.memory_refusals),"disk_refusals":sum(|h|h.disk_refusals),
        "started":sum(|h|h.started),"completed":sum(|h|h.completed),"application_failures":sum(|h|h.application_failures),
        "cancelled":sum(|h|h.cancelled),"oom_killed":sum(|h|h.oom),"start_failed":sum(|h|h.start_failed),"timeouts":sum(|h|h.timeouts)})
    }
}

#[cfg(test)]
mod tests {
    use super::*;
    const G: u64 = crate::resources::GIB;
    fn settings() -> Settings {
        Settings::from_toml_and_env("token='test-token-value-ok'\nallowlist=['alpine']\nresource_profile='server'\nmax_slots=8\nmax_job_memory='1g'\nmin_free_memory='1g'\nmin_free_disk='1g'\nmax_job_cpus=\"1.0\"",&HashMap::new()).unwrap()
    }
    fn week() -> History {
        let mut d = History::default();
        for i in 0..168 {
            let h = d.hour(i * 3600);
            h.samples = 120;
            h.capacity_min = Some(8);
            h.capacity_max = 8;
            h.memory_min = Some(8 * G);
            h.disk_min = Some(64 * G);
            h.cpu_samples = 120;
            h.cores_sum = 360.;
            h.committed_peak = 8 * G;
        }
        d
    }
    #[test]
    fn a_week_requires_demand_stable_limits_and_headroom() {
        let mut s = settings();
        let mut d = week();
        let plan = |d: &History, s: &Settings| d.plan(s, 8, 16, 32 * G, true);
        assert_eq!(plan(&d, &s)["decision"], "KEEP_CURRENT");
        d.hour(0).no_slots = 1;
        assert_eq!(plan(&d, &s)["suggested_max_slots"], 10);
        s.remote_max_slots = Some(9);
        assert_eq!(plan(&d, &s)["suggested_max_slots"], 9);
        assert!(d.plan(&s, 8, 16, 32 * G, false)["suggested_max_slots"].is_null());
        assert!(d.plan(&s, 8, 8, 32 * G, true)["suggested_max_slots"].is_null());
        d.hour(0).capacity_min = Some(6);
        assert_eq!(plan(&d, &s)["decision"], "INSUFFICIENT_DATA");
        d.hour(0).capacity_min = Some(8);
        d.hour(0).memory_min = Some(G);
        assert!(plan(&d, &s)["suggested_max_slots"].is_null());
        d.hour(0).oom = 1;
        assert_eq!(plan(&d, &s)["decision"], "REVIEW_CAPACITY");
        d.trim(240 * 3600);
        assert_eq!(plan(&d, &s)["decision"], "INSUFFICIENT_DATA");
    }

    #[test]
    fn disk_forecast_needs_consistent_daily_lows() {
        let mut d = week();
        assert_eq!(d.disk_days(G), None);
        for (t, h) in &mut d.hours {
            h.disk_min = Some((16 - (*t as u64 / 24)) * G);
        }
        assert_eq!(d.disk_days(G), Some(9));
        d.hour(168 * 3600);
        assert_eq!(d.hours.len(), 168);
        assert!(!d.hours.contains_key(&0));
    }
}
