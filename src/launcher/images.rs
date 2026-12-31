//! The images: brought before they are needed, and removed when unused.

use super::*;

impl Launcher {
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

    pub(super) async fn pull_prepared(&self, image: String) {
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
}

impl Launcher {
    /// Admission looks for this image: nothing fetches it for a job.
    pub(super) fn must_be_here(&self, image: &str) -> bool {
        if quick(image, &self.settings) {
            return false;
        }
        self.settings.pull_policy == PullPolicy::Never
            || (self.settings.scripts && crate::local::is(image))
    }

    /// Whether `image` is on the machine, asking Docker at most once per
    /// `IMAGE_SEEN_SECS` for an image that is. An absent one is asked
    /// every time, so a job sent the moment its preparation ends starts.
    pub(super) async fn image_here(&self, image: &str) -> bool {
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

    pub(super) fn preparing(&self) -> usize {
        self.prepares
            .lock()
            .expect("prepares")
            .values()
            .filter(|p| p.state == "pulling")
            .count()
    }

    /// The images no job used (or that was prepared) since `UNUSED_DAYS`
    /// before `now` and no container uses. How many went.
    pub(super) async fn remove_unused_images(&self, now: i64) -> Result<u64, LaunchError> {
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
}
