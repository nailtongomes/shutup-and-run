use crate::launcher::{valid_container_id, Launcher};
use crate::registry::{
    auth_from_docker_config, auth_from_helper_output, default_docker_config_path, pull_reference,
    valid_helper_name, AuthSource, RegistryAuth,
};
use crate::runtime::{
    AppSeen, AppSpec, Container, Inspected, Progress, Runtime, RuntimeError, StartSpec,
};
use crate::{APP_LABEL, DEADLINE_KEY, LABEL_KEY, LABEL_VALUE, NAME_PREFIX};
use async_trait::async_trait;
use bollard::auth::DockerCredentials;
use bollard::models::{
    ContainerCreateBody, ContainerState, ContainerStateStatusEnum, ContainerSummary, EventMessage,
    HostConfig, HostConfigLogConfig, NetworkCreateRequest, RestartPolicy, RestartPolicyNameEnum,
};
use bollard::query_parameters::{
    CreateContainerOptionsBuilder, CreateImageOptionsBuilder, EventsOptionsBuilder,
    InspectContainerOptions, InspectContainerOptionsBuilder, ListContainersOptionsBuilder,
    RemoveContainerOptionsBuilder, StartContainerOptions, StatsOptionsBuilder,
    StopContainerOptionsBuilder,
};
use bollard::Docker;
use futures_util::StreamExt;
use std::collections::HashMap;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

/// The micro apps' network (`src/apps.rs`).
const APP_NETWORK: &str = "shutup-and-run-apps";
/// Docker's option: may the containers of a bridge reach each other.
const ICC: &str = "com.docker.network.bridge.enable_icc";

pub struct BollardRuntime {
    docker: Docker,
    docker_config: Option<PathBuf>,
}

impl BollardRuntime {
    pub fn new(docker: Docker, docker_config: Option<PathBuf>) -> Self {
        Self {
            docker,
            docker_config,
        }
    }

    fn config_path(&self) -> PathBuf {
        self.docker_config
            .clone()
            .unwrap_or_else(default_docker_config_path)
    }

    async fn credentials_for(&self, image: &str) -> Option<DockerCredentials> {
        let path = self.config_path();
        let image = image.to_string();
        tokio::task::spawn_blocking(move || load_credentials(&path, &image))
            .await
            .ok()
            .flatten()
    }

    async fn pull_once(
        &self,
        reference: &str,
        creds: Option<DockerCredentials>,
        progress: &Progress<'_>,
    ) -> Result<(), RuntimeError> {
        let options = CreateImageOptionsBuilder::new()
            .from_image(reference)
            .build();
        let mut stream = self.docker.create_image(Some(options), None, creds);
        let mut tally = PullTally::default();
        let mut told = std::time::Instant::now();
        while let Some(item) = stream.next().await {
            let info = item.map_err(docker_err)?;
            if tally.note(&info) && told.elapsed() >= PROGRESS_EVERY {
                told = std::time::Instant::now();
                let (done, total) = tally.sums();
                progress(done, total);
            }
        }
        Ok(())
    }

    /// The apps' own network, made the first time: a bridge where no container
    /// answers another, and apart from the default one, where the jobs are.
    async fn app_network(&self) -> Result<(), RuntimeError> {
        let there = self
            .docker
            .inspect_network(
                APP_NETWORK,
                None::<bollard::query_parameters::InspectNetworkOptions>,
            )
            .await;
        let apart = |options: &Option<HashMap<String, String>>| {
            let icc = options.as_ref().and_then(|all| all.get(ICC));
            icc.is_some_and(|value| value == "false")
        };
        match there {
            Ok(network) if apart(&network.options) => return Ok(()),
            // Made by hand with that name: not one to put an app on.
            Ok(_) => {
                return Err(RuntimeError::new(format!(
                    "the network {APP_NETWORK} lets its containers reach each other: remove it"
                )))
            }
            Err(err) if is_status(&err, 404) => {}
            Err(err) => return Err(docker_err(err)),
        }
        let made = self
            .docker
            .create_network(NetworkCreateRequest {
                name: APP_NETWORK.to_string(),
                driver: Some("bridge".to_string()),
                options: Some(HashMap::from([(ICC.to_string(), "false".to_string())])),
                ..Default::default()
            })
            .await;
        match made {
            Ok(_) => Ok(()),
            Err(err) if is_status(&err, 409) => Ok(()),
            Err(err) => Err(docker_err(err)),
        }
    }

    async fn image_present(&self, image: &str) -> bool {
        self.docker.inspect_image(image).await.is_ok()
    }

    async fn list_labeled(&self, status: &str) -> Result<Vec<ContainerSummary>, RuntimeError> {
        let filters = HashMap::from([
            (
                "label".to_string(),
                vec![format!("{LABEL_KEY}={LABEL_VALUE}")],
            ),
            ("status".to_string(), vec![status.to_string()]),
        ]);
        let options = ListContainersOptionsBuilder::new()
            .all(true)
            .filters(&filters)
            .build();
        self.docker
            .list_containers(Some(options))
            .await
            .map_err(docker_err)
    }
}

#[async_trait]
impl Runtime for BollardRuntime {
    async fn pull(&self, image: &str, progress: &Progress<'_>) -> Result<(), RuntimeError> {
        let reference = pull_reference(image);
        // An image named by its digest cannot change: once here, the
        // registry is not asked again, so no network and no wait.
        if pinned(image)
            && (self.image_present(image).await
                || (reference != image && self.image_present(&reference).await))
        {
            return Ok(());
        }
        let creds = self.credentials_for(image).await;
        // A tag is pulled on every job so it stays current, then falls back
        // to a local image if the registry is unreachable. `pull_policy =
        // "missing"` asks `has_image` first instead (`Launcher`).
        let mut authed_err = None;
        if creds.is_some() {
            match self.pull_once(&reference, creds, progress).await {
                Ok(()) => return Ok(()),
                Err(err) => {
                    tracing::warn!(error = %err, %image, "authenticated pull failed; trying anonymous");
                    authed_err = Some(err);
                }
            }
        }
        match self.pull_once(&reference, None, progress).await {
            Ok(()) => Ok(()),
            Err(err) => {
                let err = authed_err.unwrap_or(err);
                let local = self.image_present(image).await
                    || (reference != image && self.image_present(&reference).await);
                if local {
                    tracing::warn!(error = %err, %image, "pull failed; using the local image");
                    Ok(())
                } else {
                    Err(err)
                }
            }
        }
    }

    async fn has_image(&self, image: &str) -> bool {
        let reference = pull_reference(image);
        self.image_present(image).await
            || (reference != image && self.image_present(&reference).await)
    }

    async fn running_ids(&self) -> Result<Vec<String>, RuntimeError> {
        let list = self.list_labeled("running").await?;
        Ok(list
            .iter()
            .filter(|c| is_ours(&c.labels))
            .map(|c| job_id_of(c).unwrap_or_default())
            .collect())
    }

    async fn start(&self, id: &str, spec: &StartSpec) -> Result<(), RuntimeError> {
        let mut labels = HashMap::new();
        labels.insert(LABEL_KEY.to_string(), LABEL_VALUE.to_string());
        labels.insert(DEADLINE_KEY.to_string(), spec.deadline_unix.to_string());
        let body = ContainerCreateBody {
            image: Some(spec.image.clone()),
            env: if spec.env.is_empty() {
                None
            } else {
                Some(spec.env.clone())
            },
            cmd: spec.command.clone(),
            labels: Some(labels),
            host_config: Some(HostConfig {
                // AutoRemove would delete the container before we can read logs.
                // We remove it ourselves after the log tail is stored.
                auto_remove: Some(false),
                nano_cpus: spec.nano_cpus,
                memory: spec.memory_bytes,
                // shortcut: MemorySwap == Memory disables extra swap. Upgrade if a
                // job must page. No restart policy: a failed container stays stopped.
                memory_swap: spec.memory_bytes,
                shm_size: spec.shm_bytes,
                binds: (!spec.binds.is_empty()).then(|| spec.binds.clone()),
                log_config: Some(log_config()),
                // A job that forks without end (a loop, a browser spawning
                // itself) stops at this many processes, not at the PC's
                // limit; and a small init reaps the zombies a browser leaves.
                pids_limit: Some(PIDS_LIMIT),
                init: Some(true),
                ..Default::default()
            }),
            ..Default::default()
        };
        let options = CreateContainerOptionsBuilder::new()
            .name(&container_ref(id))
            .build();
        let created = self
            .docker
            .create_container(Some(options), body)
            .await
            .map_err(docker_err)?;
        if !created.warnings.is_empty() {
            tracing::warn!(id = %created.id, warnings = ?created.warnings, "create warnings");
        }
        if let Err(err) = self
            .docker
            .start_container(&created.id, None::<StartContainerOptions>)
            .await
        {
            let remove = RemoveContainerOptionsBuilder::new()
                .force(true)
                .v(true)
                .build();
            if let Err(rm) = self
                .docker
                .remove_container(&created.id, Some(remove))
                .await
            {
                tracing::warn!(id = %created.id, error = %rm, "could not remove the container that failed to start");
            }
            return Err(docker_err(err));
        }
        Ok(())
    }

    async fn image_id(&self, id: &str) -> Result<Option<String>, RuntimeError> {
        self.docker
            .inspect_container(&container_ref(id), None::<InspectContainerOptions>)
            .await
            .map(|info| info.image)
            .map_err(docker_err)
    }

    async fn inspect(&self, id: &str) -> Result<Inspected, RuntimeError> {
        match self
            .docker
            .inspect_container(&container_ref(id), None::<InspectContainerOptions>)
            .await
        {
            Ok(info) => Ok(map_state(info.state)),
            Err(err) if is_status(&err, 404) => Ok(Inspected::NotFound),
            Err(err) => Err(docker_err(err)),
        }
    }

    async fn screen_address(&self, id: &str) -> Result<Option<std::net::SocketAddr>, RuntimeError> {
        match self
            .docker
            .inspect_container(&container_ref(id), None::<InspectContainerOptions>)
            .await
        {
            Ok(info) if is_ours(&info.config.as_ref().and_then(|c| c.labels.clone())) => {
                if map_state(info.state) != Inspected::Running {
                    return Ok(None);
                }
                let networks = info.network_settings.and_then(|n| n.networks);
                Ok(networks.and_then(|networks| bridge_address(&networks)))
            }
            Ok(_) => Ok(None),
            Err(err) if is_status(&err, 404) => Ok(None),
            Err(err) => Err(docker_err(err)),
        }
    }

    async fn app_create(&self, id: &str, spec: &AppSpec) -> Result<(), RuntimeError> {
        self.app_network().await?;
        let host = HostConfig {
            auto_remove: Some(false),
            nano_cpus: Some(spec.nano_cpus),
            memory: Some(spec.memory_bytes),
            memory_swap: Some(spec.memory_bytes),
            binds: Some(vec![format!("{}:/data", spec.data.display())]),
            log_config: Some(log_config()),
            pids_limit: Some(PIDS_LIMIT),
            init: Some(true),
            network_mode: Some(APP_NETWORK.to_string()),
            // One a person stopped stays stopped through a reboot.
            restart_policy: Some(RestartPolicy {
                name: Some(RestartPolicyNameEnum::UNLESS_STOPPED),
                maximum_retry_count: None,
            }),
            security_opt: Some(vec!["no-new-privileges:true".to_string()]),
            ..Default::default()
        };
        let body = ContainerCreateBody {
            image: Some(spec.image.clone()),
            env: Some(spec.env.clone()),
            // Empty: the image's own program is not in front of ours.
            entrypoint: spec.code.as_ref().map(|_| Vec::new()),
            cmd: spec.command.clone(),
            labels: Some(HashMap::from([(APP_LABEL.to_string(), spec.name.clone())])),
            host_config: Some(host),
            ..Default::default()
        };
        let options = CreateContainerOptionsBuilder::new()
            .name(&container_ref(id))
            .build();
        self.docker
            .create_container(Some(options), body)
            .await
            .map_err(docker_err)?;
        if let Some(code) = &spec.code {
            let tar = crate::apps::as_tar(code);
            let options = bollard::query_parameters::UploadToContainerOptionsBuilder::new()
                .path("/tmp")
                .build();
            let sent = self
                .docker
                .upload_to_container(
                    &container_ref(id),
                    Some(options),
                    bollard::body_full(tar.into()),
                )
                .await;
            if let Err(err) = sent {
                // Without its code it would never start: made again whole.
                let _ = self.remove(id).await;
                return Err(docker_err(err));
            }
        }
        // One that does not start stays, for whoever asked to remove.
        self.app_start(id).await
    }

    async fn app_see(&self, id: &str) -> Result<Option<AppSeen>, RuntimeError> {
        let info = match self
            .docker
            .inspect_container(&container_ref(id), None::<InspectContainerOptions>)
            .await
        {
            Ok(info) => info,
            Err(err) if is_status(&err, 404) => return Ok(None),
            Err(err) => return Err(docker_err(err)),
        };
        let labels = info.config.and_then(|c| c.labels).unwrap_or_default();
        if !labels.contains_key(APP_LABEL) {
            return Err(RuntimeError::new(format!(
                "{} is a container that is not a micro app of this server",
                container_ref(id)
            )));
        }
        let state = info.state.unwrap_or_default();
        let running = state.running == Some(true) && state.restarting != Some(true);
        let networks = info.network_settings.and_then(|n| n.networks);
        let address = networks
            .and_then(|networks| networks.get(APP_NETWORK)?.ip_address.clone())
            .and_then(|ip| ip.parse().ok());
        Ok(Some(AppSeen {
            running,
            restarting: state.restarting == Some(true),
            exit_code: state.exit_code.unwrap_or(0),
            oom: state.oom_killed == Some(true),
            restarts: info.restart_count.unwrap_or(0),
            address: address.filter(|_| running),
        }))
    }

    async fn app_image(&self, id: &str, image: &str) -> Option<String> {
        let (id, options) = (container_ref(id), None::<InspectContainerOptions>);
        let info = self.docker.inspect_container(&id, options).await.ok()?;
        let info = self.docker.inspect_image(&info.image?).await.ok()?;
        crate::apps::exact_image(image, &info.repo_digests?)
    }

    async fn app_start(&self, id: &str) -> Result<(), RuntimeError> {
        self.docker
            .start_container(&container_ref(id), None::<StartContainerOptions>)
            .await
            .map_err(docker_err)
    }

    async fn app_rename(&self, id: &str, to: &str) -> Result<(), RuntimeError> {
        let options = bollard::query_parameters::RenameContainerOptionsBuilder::new()
            .name(&container_ref(to))
            .build();
        self.docker
            .rename_container(&container_ref(id), options)
            .await
            .map_err(docker_err)
    }

    async fn app_pause(&self, id: &str, pause: bool) -> Result<(), RuntimeError> {
        let id = container_ref(id);
        let done = match pause {
            true => self.docker.pause_container(&id).await,
            false => self.docker.unpause_container(&id).await,
        };
        done.map_err(docker_err)
    }

    async fn image_port(&self, image: &str) -> Option<u16> {
        let info = self.docker.inspect_image(image).await.ok()?;
        let ports = info.config?.exposed_ports?;
        let ports = serde_json::to_value(ports).ok()?;
        crate::apps::only_port(&ports)
    }

    async fn containers(&self) -> Result<Vec<Container>, RuntimeError> {
        // shortcut: at most 200 listed and inspected, enough for a server of
        // jobs; a host with more containers than that is said by count.
        let options = ListContainersOptionsBuilder::new().all(true).build();
        let list = self
            .docker
            .list_containers(Some(options))
            .await
            .map_err(docker_err)?;
        let mut out = Vec::new();
        for c in list.into_iter().take(200) {
            let ours = is_ours(&c.labels);
            let running = matches!(
                c.state,
                Some(bollard::models::ContainerSummaryStateEnum::RUNNING)
            );
            let published = c
                .ports
                .iter()
                .flatten()
                .filter_map(|p| Some((p.ip.clone().unwrap_or_default(), p.public_port?)))
                .collect();
            let mut container = Container {
                id: c.id.clone().unwrap_or_default(),
                ours,
                running,
                image: c.image.clone().unwrap_or_default(),
                name: c
                    .names
                    .iter()
                    .flatten()
                    .next()
                    .map(|n| n.trim_start_matches('/').to_string())
                    .unwrap_or_default(),
                published,
                ..Container::default()
            };
            container.app = c.labels.as_ref().is_some_and(|l| l.contains_key(APP_LABEL));
            if !ours {
                if let Ok(info) = self
                    .docker
                    .inspect_container(&container.id, None::<InspectContainerOptions>)
                    .await
                {
                    let host = info.host_config.as_ref();
                    container.privileged = Some(host.and_then(|h| h.privileged).unwrap_or(false));
                    let log = host.and_then(|h| h.log_config.as_ref());
                    let json_file = log
                        .and_then(|l| l.typ.as_deref())
                        .is_none_or(|t| t == "json-file");
                    container.log_json = log.and_then(|l| l.typ.as_deref()) == Some("json-file");
                    // `-1` is Docker's own word for no limit.
                    container.log_bounded = !json_file
                        || log
                            .and_then(|l| l.config.as_ref())
                            .and_then(|c| c.get("max-size"))
                            .is_some_and(|size| size.trim() != "-1");
                    container.log_path = info.log_path.filter(|p| !p.is_empty());
                }
            }
            out.push(container);
        }
        Ok(out)
    }

    async fn oom_killed(&self, id: &str) -> Result<bool, RuntimeError> {
        match self
            .docker
            .inspect_container(&container_ref(id), None::<InspectContainerOptions>)
            .await
        {
            Ok(info) => Ok(info.state.and_then(|s| s.oom_killed).unwrap_or(false)),
            Err(err) if is_status(&err, 404) => Ok(false),
            Err(err) => Err(docker_err(err)),
        }
    }

    async fn disk_written(&self, id: &str) -> Result<Option<u64>, RuntimeError> {
        // Docker walks the container's layer to size it: bounded, since a
        // job that wrote millions of files must not hold its own end.
        let options = InspectContainerOptionsBuilder::new().size(true).build();
        let read = tokio::time::timeout(
            Duration::from_secs(20),
            self.docker
                .inspect_container(&container_ref(id), Some(options)),
        )
        .await;
        match read {
            Ok(Ok(info)) => Ok(info.size_rw.map(|bytes| bytes.max(0) as u64)),
            Ok(Err(err)) if is_status(&err, 404) => Ok(None),
            Ok(Err(err)) => Err(docker_err(err)),
            Err(_) => Ok(None),
        }
    }

    async fn stats(&self, id: &str) -> Result<Option<crate::runtime::Stats>, RuntimeError> {
        // One reading, not a stream: the counters are totals since the start.
        let options = StatsOptionsBuilder::default()
            .stream(false)
            .one_shot(true)
            .build();
        let mut stats = self.docker.stats(&container_ref(id), Some(options));
        let read = tokio::time::timeout(Duration::from_secs(5), stats.next()).await;
        match read {
            Ok(Some(Ok(stats))) => {
                let cpu = stats.cpu_stats.as_ref();
                let memory = stats.memory_stats.as_ref();
                // cgroup v2 calls the page cache inactive_file, v1 total_inactive_file.
                let cache = memory
                    .and_then(|m| m.stats.as_ref())
                    .and_then(|s| {
                        s.get("inactive_file")
                            .or_else(|| s.get("total_inactive_file"))
                    })
                    .copied()
                    .unwrap_or(0);
                Ok(Some(crate::runtime::Stats {
                    throttling: cpu
                        .and_then(|cpu| cpu.throttling_data.as_ref())
                        .and_then(|data| {
                            Some(crate::runtime::Throttling {
                                periods: data.periods?,
                                throttled_periods: data.throttled_periods?,
                            })
                        }),
                    cpu_ns: cpu
                        .and_then(|cpu| cpu.cpu_usage.as_ref())
                        .and_then(|usage| usage.total_usage)
                        .filter(|ns| *ns > 0),
                    memory_bytes: memory
                        .and_then(|m| m.usage)
                        .filter(|bytes| *bytes > 0)
                        .map(|bytes| bytes.saturating_sub(cache)),
                    network_bytes: stats.networks.as_ref().map(|networks| {
                        networks
                            .values()
                            .map(|n| n.rx_bytes.unwrap_or(0) + n.tx_bytes.unwrap_or(0))
                            .sum()
                    }),
                }))
            }
            Ok(Some(Err(err))) if is_status(&err, 404) => Ok(None),
            Ok(Some(Err(err))) => Err(docker_err(err)),
            Ok(None) => Ok(None),
            Err(_) => Err(RuntimeError::new("docker stats did not answer in 5 s")),
        }
    }

    async fn applied(&self, id: &str) -> Result<Option<crate::runtime::Applied>, RuntimeError> {
        match self
            .docker
            .inspect_container(&container_ref(id), None::<InspectContainerOptions>)
            .await
        {
            Ok(info) => Ok(info.host_config.map(|host| crate::runtime::Applied {
                nano_cpus: host.nano_cpus.unwrap_or(0),
                memory_bytes: host.memory.unwrap_or(0),
                memory_swap: host.memory_swap.unwrap_or(0),
            })),
            Err(err) if is_status(&err, 404) => Ok(None),
            Err(err) => Err(docker_err(err)),
        }
    }

    async fn list_expired(&self, now_unix: u64) -> Result<Vec<String>, RuntimeError> {
        let list = self.list_labeled("running").await?;
        let mut ids = Vec::new();
        for container in list {
            if !is_ours(&container.labels) {
                continue;
            }
            let Some(id) = job_id_of(&container) else {
                continue;
            };
            let deadline = container
                .labels
                .as_ref()
                .and_then(|labels| labels.get(DEADLINE_KEY))
                .and_then(|value| value.parse::<u64>().ok());
            // No deadline would pin the slot until someone kills it by hand.
            if deadline.map(|value| value <= now_unix).unwrap_or(true) {
                ids.push(id);
            }
        }
        Ok(ids)
    }

    async fn kill(&self, id: &str) -> Result<(), RuntimeError> {
        // SIGTERM (or the image's STOPSIGNAL), then SIGKILL after the grace:
        // a job gets the chance to write its result and close its browser.
        let options = StopContainerOptionsBuilder::new()
            .t(KILL_GRACE_SECS)
            .build();
        match self
            .docker
            .stop_container(&container_ref(id), Some(options))
            .await
        {
            Ok(()) => Ok(()),
            // Gone, or already stopped.
            Err(err) if is_status(&err, 404) || is_status(&err, 304) || is_status(&err, 409) => {
                Ok(())
            }
            Err(err) => Err(docker_err(err)),
        }
    }

    async fn cleanup_created(&self) -> Result<usize, RuntimeError> {
        // shortcut: only recovers a crash between create and start. Upgrade if
        // containers are ever created without an immediate start.
        let list = self.list_labeled("created").await?;
        let mut removed = 0usize;
        for container in list {
            if !is_ours(&container.labels) {
                continue;
            }
            let Some(id) = container.id else { continue };
            let options = RemoveContainerOptionsBuilder::new()
                .force(true)
                .v(true)
                .build();
            self.docker
                .remove_container(&id, Some(options))
                .await
                .map_err(docker_err)?;
            removed += 1;
        }
        Ok(removed)
    }

    async fn tail_logs(&self, id: &str, lines: usize) -> Result<String, RuntimeError> {
        let tail = lines.max(1).to_string();
        let options = bollard::query_parameters::LogsOptionsBuilder::new()
            .stdout(true)
            .stderr(true)
            .tail(&tail)
            .build();
        let mut stream = self.docker.logs(&container_ref(id), Some(options));
        let mut buf = String::new();
        while let Some(item) = stream.next().await {
            match item {
                Ok(chunk) => buf.push_str(&chunk.to_string()),
                Err(err) if is_status(&err, 404) => break,
                Err(err) => return Err(docker_err(err)),
            }
        }
        Ok(buf)
    }

    async fn output(&self, id: &str, max_bytes: usize) -> Result<Vec<u8>, RuntimeError> {
        // All of it is read, and only the end is held: twice the limit at
        // most, trimmed as it grows.
        let options = bollard::query_parameters::LogsOptionsBuilder::new()
            .stdout(true)
            .stderr(true)
            .build();
        let mut stream = self.docker.logs(&container_ref(id), Some(options));
        let mut kept: Vec<u8> = Vec::new();
        while let Some(item) = stream.next().await {
            match item {
                Ok(chunk) => {
                    kept.extend_from_slice(&chunk.into_bytes());
                    if kept.len() > 2 * max_bytes {
                        kept.drain(..kept.len() - max_bytes);
                    }
                }
                Err(err) if is_status(&err, 404) => break,
                Err(err) => return Err(docker_err(err)),
            }
        }
        Ok(crate::joblogs::clip(&kept, max_bytes).to_vec())
    }

    async fn remove(&self, id: &str) -> Result<(), RuntimeError> {
        // `v`: the anonymous volumes an image's VOLUME made go with it, or
        // they would stay on the PC's disk after every job.
        let options = RemoveContainerOptionsBuilder::new()
            .force(true)
            .v(true)
            .build();
        match self
            .docker
            .remove_container(&container_ref(id), Some(options))
            .await
        {
            Ok(()) => Ok(()),
            Err(err) if is_status(&err, 404) => Ok(()),
            Err(err) => Err(docker_err(err)),
        }
    }

    async fn list_stopped(&self) -> Result<Vec<String>, RuntimeError> {
        let mut ids = Vec::new();
        for status in ["exited", "dead"] {
            for container in self.list_labeled(status).await? {
                if !is_ours(&container.labels) {
                    continue;
                }
                if let Some(id) = job_id_of(&container) {
                    ids.push(id);
                }
            }
        }
        Ok(ids)
    }

    async fn local_image_id(&self, image: &str) -> Result<Option<String>, RuntimeError> {
        match self.docker.inspect_image(image).await {
            Ok(info) => Ok(info.id),
            Err(e) if is_status(&e, 404) => Ok(None),
            Err(e) => Err(docker_err(e)),
        }
    }

    async fn remove_stopped(&self, id: &str) -> Result<bool, RuntimeError> {
        // Resolve once and delete by immutable container ID, never by a reused
        // name. Docker must refuse the removal if the container started again.
        let info = match self
            .docker
            .inspect_container(&container_ref(id), None::<InspectContainerOptions>)
            .await
        {
            Ok(info) => info,
            Err(e) if is_status(&e, 404) => return Ok(false),
            Err(e) => return Err(docker_err(e)),
        };
        if !is_ours(&info.config.and_then(|c| c.labels))
            || !matches!(
                info.state.and_then(|s| s.status),
                Some(ContainerStateStatusEnum::EXITED | ContainerStateStatusEnum::DEAD)
            )
        {
            return Ok(false);
        }
        let Some(actual) = info.id else {
            return Ok(false);
        };
        let options = RemoveContainerOptionsBuilder::new()
            .force(false)
            .v(true)
            .build();
        match self.docker.remove_container(&actual, Some(options)).await {
            Ok(()) => Ok(true),
            Err(e) if is_status(&e, 404) => Ok(false),
            Err(e) => Err(docker_err(e)),
        }
    }

    async fn image_in_use(&self, image: &str) -> Result<bool, RuntimeError> {
        let filters = HashMap::from([("ancestor".to_string(), vec![image.to_string()])]);
        let options = ListContainersOptionsBuilder::new()
            .all(true)
            .filters(&filters)
            .build();
        let list = self
            .docker
            .list_containers(Some(options))
            .await
            .map_err(docker_err)?;
        Ok(!list.is_empty())
    }

    async fn remove_image(&self, image: &str) -> Result<(), RuntimeError> {
        let options = bollard::query_parameters::RemoveImageOptionsBuilder::new()
            .force(false)
            .build();
        match self.docker.remove_image(image, Some(options), None).await {
            Ok(_) => Ok(()),
            // Already gone, removed by hand or by an earlier pass.
            Err(bollard::errors::Error::DockerResponseServerError {
                status_code: 404, ..
            }) => Ok(()),
            Err(err) => Err(docker_err(err)),
        }
    }

    async fn prune_dangling(&self) -> Result<u64, RuntimeError> {
        // With no filter Docker prunes dangling images only.
        let answer = self
            .docker
            .prune_images(None::<bollard::query_parameters::PruneImagesOptions>)
            .await
            .map_err(docker_err)?;
        Ok(answer.space_reclaimed.unwrap_or(0).max(0) as u64)
    }

    async fn untagged_images(&self) -> Result<Vec<String>, RuntimeError> {
        // Not `prune` nor its `dangling` filter: an image a job names by its
        // digest has no tag either, and both would take it.
        let images = self
            .docker
            .list_images(None::<bollard::query_parameters::ListImagesOptions>)
            .await
            .map_err(docker_err)?;
        let used: std::collections::HashSet<String> = self
            .docker
            .list_containers(Some(ListContainersOptionsBuilder::new().all(true).build()))
            .await
            .map_err(docker_err)?
            .into_iter()
            .filter_map(|c| c.image_id)
            .collect();
        Ok(images
            .into_iter()
            .filter(|i| i.repo_tags.iter().all(|t| t == "<none>:<none>"))
            .map(|i| i.id)
            .filter(|id| !used.contains(id))
            .collect())
    }

    async fn prune_volumes(&self) -> Result<u64, RuntimeError> {
        // `all=false` is anonymous volumes only, which is also the default
        // since Docker 23. An older daemon, which would prune named ones
        // too, refuses the filter, and nothing is removed.
        let filters = HashMap::from([("all".to_string(), vec!["false".to_string()])]);
        let options = bollard::query_parameters::PruneVolumesOptionsBuilder::new()
            .filters(&filters)
            .build();
        let answer = self
            .docker
            .prune_volumes(Some(options))
            .await
            .map_err(docker_err)?;
        Ok(answer.volumes_deleted.map_or(0, |v| v.len() as u64))
    }
}

pub fn spawn_exit_watcher(docker: Docker, launcher: Arc<Launcher>) {
    crate::alive::keep("docker events", move || {
        let (docker, launcher) = (docker.clone(), launcher.clone());
        async move {
            loop {
                if let Err(err) = watch_once(&docker, &launcher).await {
                    tracing::warn!(error = %err, "docker event stream ended");
                }
                tokio::time::sleep(Duration::from_secs(2)).await;
            }
        }
    });
}

async fn watch_once(docker: &Docker, launcher: &Launcher) -> Result<(), RuntimeError> {
    let filters = HashMap::from([
        ("type".to_string(), vec!["container".to_string()]),
        ("event".to_string(), vec!["die".to_string()]),
        (
            "label".to_string(),
            vec![format!("{LABEL_KEY}={LABEL_VALUE}")],
        ),
    ]);
    let options = EventsOptionsBuilder::new().filters(&filters).build();
    let mut stream = docker.events(Some(options));
    while let Some(item) = stream.next().await {
        let event = item.map_err(docker_err)?;
        if let Some((id, code)) = exit_from_event(&event) {
            launcher.on_exit(&id, code).await;
        }
    }
    Ok(())
}

fn exit_from_event(event: &EventMessage) -> Option<(String, i64)> {
    let actor = event.actor.as_ref()?;
    let attrs = actor.attributes.as_ref()?;
    let by_label = attrs
        .get(LABEL_KEY)
        .is_some_and(|value| value == LABEL_VALUE);
    let name = attrs.get("name").map(|name| name.trim_start_matches('/'));
    let by_name = name.is_some_and(|name| name.starts_with(NAME_PREFIX));
    if !by_label && !by_name {
        return None;
    }
    let id = name
        .and_then(job_id_from_name)
        .or_else(|| actor.id.clone().filter(|id| valid_container_id(id)))?;
    let code = attrs.get("exitCode")?.parse().ok()?;
    Some((id, code))
}

/// A job's container is on Docker's default bridge: its address there,
/// port [`crate::runtime::SCREEN_PORT`].
fn bridge_address(
    networks: &HashMap<String, bollard::models::EndpointSettings>,
) -> Option<std::net::SocketAddr> {
    let ip = networks
        .get("bridge")
        .or_else(|| networks.values().next())?
        .ip_address
        .as_deref()?
        .parse::<std::net::IpAddr>()
        .ok()?;
    Some(std::net::SocketAddr::new(ip, crate::runtime::SCREEN_PORT))
}

fn is_ours(labels: &Option<HashMap<String, String>>) -> bool {
    labels
        .as_ref()
        .and_then(|labels| labels.get(LABEL_KEY))
        .is_some_and(|value| value == LABEL_VALUE)
}

fn map_state(state: Option<ContainerState>) -> Inspected {
    let Some(state) = state else {
        return Inspected::NotFound;
    };
    match state.status {
        Some(
            ContainerStateStatusEnum::RUNNING
            | ContainerStateStatusEnum::PAUSED
            | ContainerStateStatusEnum::RESTARTING
            | ContainerStateStatusEnum::CREATED,
        ) => Inspected::Running,
        _ => Inspected::Exited {
            exit_code: state.exit_code.unwrap_or(-1),
        },
    }
}

fn load_credentials(path: &std::path::Path, image: &str) -> Option<DockerCredentials> {
    let text = std::fs::read_to_string(path).ok()?;
    let source = match auth_from_docker_config(&text, image) {
        Ok(source) => source,
        Err(err) => {
            tracing::warn!(error = %err, "ignoring docker config.json");
            return None;
        }
    };
    let auth = match source {
        AuthSource::Anonymous => return None,
        AuthSource::Basic(auth) => auth,
        AuthSource::Helper { helper, server } => match run_helper(&helper, &server) {
            Ok(auth) => auth,
            Err(err) => {
                tracing::warn!(error = %err, "credential helper failed; anonymous pull");
                return None;
            }
        },
    };
    Some(to_docker_credentials(auth, image))
}

fn to_docker_credentials(auth: RegistryAuth, image: &str) -> DockerCredentials {
    DockerCredentials {
        username: auth.username,
        password: auth.password,
        identitytoken: auth.identitytoken,
        serveraddress: Some(crate::registry::registry_host(image).to_string()),
        ..Default::default()
    }
}

/// How long a credential helper may take before the pull goes on without it.
const HELPER_LIMIT: std::time::Duration = std::time::Duration::from_secs(5);

fn run_helper(helper: &str, server: &str) -> Result<RegistryAuth, String> {
    if !valid_helper_name(helper) {
        return Err("invalid credential helper name".into());
    }
    // The server name goes on stdin, never on the command line.
    let bin = format!("docker-credential-{helper}");
    let mut child = std::process::Command::new(&bin)
        .stdin(std::process::Stdio::piped())
        .stdout(std::process::Stdio::piped())
        .stderr(std::process::Stdio::null())
        .spawn()
        .map_err(|err| format!("could not run {bin}: {err}"))?;
    if let Some(mut stdin) = child.stdin.take() {
        use std::io::Write;
        let _ = stdin.write_all(server.as_bytes());
    }
    let stdout = wait_capped(&mut child, HELPER_LIMIT)?;
    auth_from_helper_output(&String::from_utf8_lossy(&stdout))
}

/// What `child` printed, once it exits with 0 within `limit`. One that
/// takes longer is killed: a helper waiting on a prompt or a dead keyring
/// must not hold the job's pull.
fn wait_capped(
    child: &mut std::process::Child,
    limit: std::time::Duration,
) -> Result<Vec<u8>, String> {
    use std::io::Read;
    let mut stdout = child.stdout.take();
    let reader = std::thread::spawn(move || {
        let mut out = Vec::new();
        if let Some(pipe) = stdout.as_mut() {
            let _ = pipe.read_to_end(&mut out);
        }
        out
    });
    let deadline = std::time::Instant::now() + limit;
    let status = loop {
        match child.try_wait() {
            Ok(Some(status)) => break status,
            Ok(None) if std::time::Instant::now() < deadline => {
                std::thread::sleep(std::time::Duration::from_millis(20))
            }
            Ok(None) => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(format!(
                    "credential helper took more than {}s",
                    limit.as_secs_f32()
                ));
            }
            Err(err) => return Err(format!("credential helper: {err}")),
        }
    };
    if !status.success() {
        return Err(format!("credential helper exited with {status}"));
    }
    Ok(reader.join().unwrap_or_default())
}

/// The most processes one container may hold. A constant: it keeps a job
/// that forks without end from taking the PC with it.
const PIDS_LIMIT: i64 = 4096;

/// Seconds between SIGTERM and SIGKILL at a timeout or a stop.
pub const KILL_GRACE_SECS: i32 = 10;

/// How often a download in progress is reported: the job's row is written
/// each time.
const PROGRESS_EVERY: std::time::Duration = std::time::Duration::from_secs(3);

/// The bytes of an image download, layer by layer, from Docker's messages:
/// `Downloading` carries a layer's bytes so far and its size, and a layer
/// that is through (`Download complete`, `Pull complete`) counts whole. A
/// layer already here is not downloaded and does not count.
#[derive(Default)]
struct PullTally {
    layers: HashMap<String, (u64, u64)>,
}

impl PullTally {
    /// True when the sums changed.
    fn note(&mut self, info: &bollard::models::CreateImageInfo) -> bool {
        let (Some(id), Some(status)) = (info.id.as_deref(), info.status.as_deref()) else {
            return false;
        };
        let detail = info.progress_detail.as_ref();
        let read = |v: Option<i64>| v.unwrap_or(0).max(0) as u64;
        let next = match status {
            "Downloading" => match detail {
                Some(d) => (read(d.current), read(d.total)),
                None => return false,
            },
            "Download complete" | "Verifying Checksum" | "Pull complete" => {
                match self.layers.get(id) {
                    Some(&(_, total)) => (total, total),
                    None => return false,
                }
            }
            _ => return false,
        };
        self.layers.insert(id.to_string(), next) != Some(next)
    }

    fn sums(&self) -> (u64, u64) {
        self.layers.values().fold((0, 0), |(d, t), &(done, total)| {
            (d + done.min(total), t + total)
        })
    }
}

/// `repo@sha256:...`: the one image reference that cannot change.
fn pinned(image: &str) -> bool {
    image.contains("@sha256:")
}

/// What Docker keeps of a container's output: two files of 5 MB at most,
/// so a job or a managed container that prints for days does not fill the
/// disk. The job's own log file is the last 256 KiB of it.
fn log_config() -> HostConfigLogConfig {
    HostConfigLogConfig {
        typ: Some("json-file".to_string()),
        config: Some(HashMap::from([
            ("max-size".to_string(), "5m".to_string()),
            ("max-file".to_string(), "2".to_string()),
        ])),
    }
}

/// The job id is chosen before the image is pulled, so the container is named
/// after it and addressed by that name. A 64 character id is a row written
/// before this change, when the job id was the container id itself.
fn container_ref(id: &str) -> String {
    if id.len() == 64 {
        id.to_string()
    } else {
        format!("{NAME_PREFIX}{id}")
    }
}

fn job_id_from_name(name: &str) -> Option<String> {
    name.trim_start_matches('/')
        .strip_prefix(NAME_PREFIX)
        .filter(|id| valid_container_id(id))
        .map(str::to_string)
}

fn job_id_of(container: &ContainerSummary) -> Option<String> {
    container
        .names
        .iter()
        .flatten()
        .find_map(|name| job_id_from_name(name))
        .or_else(|| container.id.clone())
}

fn is_status(err: &bollard::errors::Error, code: u16) -> bool {
    matches!(
        err,
        bollard::errors::Error::DockerResponseServerError { status_code, .. } if *status_code == code
    )
}

fn docker_err(err: bollard::errors::Error) -> RuntimeError {
    RuntimeError::new(err.to_string())
}

/// The local Docker socket. `DOCKER_HOST` may name another unix socket.
pub fn connect_docker() -> Result<bollard::Docker, String> {
    match std::env::var("DOCKER_HOST") {
        Ok(host) if host.starts_with("unix://") => {
            let path = host.trim_start_matches("unix://");
            bollard::Docker::connect_with_socket(path, 120, bollard::API_DEFAULT_VERSION)
                .map_err(|err| err.to_string())
        }
        Ok(host) => Err(format!(
            "DOCKER_HOST={host} is not a local socket. shutup-and-run only talks to a unix socket."
        )),
        Err(_) => bollard::Docker::connect_with_socket_defaults().map_err(|err| err.to_string()),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[cfg(unix)]
    #[test]
    fn a_credential_helper_gets_a_few_seconds() {
        let spawn = |script: &str| {
            std::process::Command::new("sh")
                .args(["-c", script])
                .stdout(std::process::Stdio::piped())
                .spawn()
                .unwrap()
        };
        let limit = std::time::Duration::from_millis(300);
        let quick = wait_capped(&mut spawn("echo '{}'"), limit).unwrap();
        assert_eq!(String::from_utf8_lossy(&quick).trim(), "{}");
        let started = std::time::Instant::now();
        let slow = wait_capped(&mut spawn("sleep 5"), limit).unwrap_err();
        assert!(slow.contains("more than"), "{slow}");
        assert!(started.elapsed() < std::time::Duration::from_secs(3));
        assert!(wait_capped(&mut spawn("exit 1"), limit).is_err());
    }

    #[test]
    fn a_download_counts_the_bytes_of_the_layers_it_fetches() {
        let info =
            |id: &str, status: &str, detail: Option<(i64, i64)>| bollard::models::CreateImageInfo {
                id: Some(id.into()),
                status: Some(status.into()),
                progress_detail: detail.map(|(current, total)| bollard::models::ProgressDetail {
                    current: Some(current),
                    total: Some(total),
                }),
                ..Default::default()
            };
        let mut tally = PullTally::default();
        assert!(!tally.note(&info("a", "Already exists", None)));
        assert!(!tally.note(&info("b", "Pulling fs layer", None)));
        assert!(tally.note(&info("b", "Downloading", Some((10, 100)))));
        assert!(!tally.note(&info("b", "Downloading", Some((10, 100)))));
        assert!(tally.note(&info("c", "Downloading", Some((5, 50)))));
        assert_eq!(tally.sums(), (15, 150));
        assert!(tally.note(&info("b", "Download complete", None)));
        assert_eq!(tally.sums(), (105, 150));
        // Extracting has its own counts; the download does not go back.
        assert!(!tally.note(&info("b", "Extracting", Some((1, 100)))));
        assert_eq!(tally.sums(), (105, 150));
    }

    #[test]
    fn only_a_digest_pins_an_image() {
        assert!(pinned("ghcr.io/acme/job@sha256:0123abcd"));
        assert!(pinned("alpine:3.20@sha256:0123abcd"));
        assert!(!pinned("alpine:3.20"));
        assert!(!pinned("alpine"));
    }

    #[test]
    fn a_container_keeps_at_most_ten_megabytes_of_output() {
        let config = log_config();
        assert_eq!(config.typ.as_deref(), Some("json-file"));
        let opts = config.config.unwrap();
        assert_eq!(opts["max-size"], "5m");
        assert_eq!(opts["max-file"], "2");
    }
}
