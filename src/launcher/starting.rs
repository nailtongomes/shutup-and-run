//! From a request to a running container: the slot, the image, the start.

use super::*;

impl Launcher {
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
}

impl Launcher {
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

    pub(super) async fn schedule_checked(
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
}

impl Launcher {
    pub(super) async fn admit(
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
    pub(super) async fn start_permit(&self, id: &str) -> Option<tokio::sync::OwnedSemaphorePermit> {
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
    pub(super) fn release_start(&self, id: &str) {
        self.permits.lock().expect("permits").remove(id);
    }

    pub(super) async fn pull_and_start(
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
}
