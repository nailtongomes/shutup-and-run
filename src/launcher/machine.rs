//! The machine under the jobs: its room, its safety, who is using it.

use super::*;

impl Launcher {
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
    pub(super) fn shortage_for(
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
    pub(super) fn committed_for(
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

    pub(super) fn safety_with(&self, machine: &crate::safety::Readings) -> crate::safety::Report {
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
    pub(super) fn note_safety(&self, report: &crate::safety::Report) {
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
    pub(super) fn sample_early(self: &Arc<Self>, id: &str) {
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

    pub(super) async fn sample_one(&self, id: &str) {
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

    pub(super) fn waiting_for_with(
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
}
