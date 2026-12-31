//! How a job ends: stopped, finished or found gone, its log kept, and its
//! callback sent until it is heard.

use super::*;

impl Launcher {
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
    pub(super) async fn complete(&self, id: &str, exit_code: Option<i64>, witnessed: bool) {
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
    pub(super) fn give_back_memory(&self) {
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
    pub(super) async fn save_output(&self, id: &str) {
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
}

impl Launcher {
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
}

impl Launcher {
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

    pub(super) fn fire_callback(&self, job: &JobRecord) {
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
