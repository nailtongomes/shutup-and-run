//! `wsl doctor`.

use super::*;

pub(super) async fn doctor_cli(args: &[String]) -> WslResult<ExitCode> {
    let flags = parse_flags(args, &["--smoke-image"], &["--json", "--report"])?;
    let image = flags.get("--smoke-image").unwrap_or(DEFAULT_SMOKE_IMAGE);
    let (mut checks, inner) = doctor(image, SERVICE_WAIT_SECS)?;
    // Internet sharing runs on Windows itself, with or without WSL.
    checks.extend(crate::internet::checks_if_configured());
    // Only on a PC the doctor got through: one without WSL keeps its one line.
    if inner.is_some() {
        checks.extend(update_check(
            env!("CARGO_PKG_VERSION"),
            latest_release().await.as_deref(),
        ));
    }
    // The inner doctor masked its own secrets; the lines added here have none.
    let out = crate::cli::doctor_out(
        "windows (WSL2)",
        &checks,
        inner
            .as_ref()
            .map(|v| &v["config"])
            .filter(|v| !v.is_null()),
        inner
            .as_ref()
            .map(|v| &v["status"])
            .filter(|v| !v.is_null()),
        &[],
        &recent_log_problems(),
        flags.has("--report"),
    );
    let mut out = out;
    crate::hints::attach(&mut out.json, out.code);
    if flags.has("--json") {
        println!("{}", out.json);
    } else {
        println!("{}", out.text);
    }
    Ok(ExitCode::from(out.code))
}

/// Each check needs the one before it. The first failure stops the list,
/// so a machine without WSL gets one line, not a page of errors.
///
/// The second value is what the doctor inside the distribution answered:
/// its checks are already in the list, and its masked config and status go
/// into the report.
pub(super) fn doctor(
    smoke_image: &str,
    service_wait_secs: u32,
) -> WslResult<(Vec<Check>, Option<serde_json::Value>)> {
    let mut checks = Vec::new();

    let status = match wsl_status() {
        Ok(out) => out,
        Err(e) => {
            checks.push(check("wsl", false, e.to_string()).coded("WSL_UNAVAILABLE"));
            return Ok((checks, None));
        }
    };
    if !status.ok() {
        checks.push(check("wsl", false, status.one_line()).coded("WSL_UNAVAILABLE"));
        return Ok((checks, None));
    }
    checks.push(check("wsl", true, status.one_line()));

    match our_distro()? {
        Some(d) if d.version == "2" => checks.push(check(
            "distribution",
            true,
            format!("{DISTRO} ({})", d.state),
        )),
        Some(d) => {
            checks.push(check(
                "distribution",
                false,
                format!("{DISTRO} is WSL version {}; it must be 2", d.version),
            ));
            return Ok((checks, None));
        }
        None => {
            checks.push(
                check("distribution", false, format!("{DISTRO} is not registered"))
                    .coded("DISTRIBUTION_MISSING"),
            );
            return Ok((checks, None));
        }
    }

    // A stopped distribution boots here, and dockerd needs a few seconds
    // after that, so the first answer is awaited rather than failed.
    let docker = sh_in_distro(
        "i=0; until docker info --format {{.ServerVersion}} 2>/dev/null; do i=$((i + 1)); [ $i -ge 30 ] && { docker info; exit 1; }; sleep 1; done",
        None,
        DISTRO_START,
    )?;
    if !docker.ok() {
        checks.push(check("docker", false, docker.one_line()).coded("DOCKER_UNAVAILABLE"));
        return Ok((checks, None));
    }
    checks.push(check(
        "docker",
        true,
        format!("engine {}", docker.one_line()),
    ));

    // Not labeled shutup-and-run=1, so it never counts as one of our slots.
    let smoke = in_distro(
        &[
            "docker",
            "run",
            "--rm",
            "--label",
            "shutup-and-run.doctor=1",
            smoke_image,
        ],
        None,
        SMOKE,
    )?;
    let first = smoke.text();
    let first = first
        .lines()
        .map(str::trim)
        .find(|l| !l.is_empty())
        .unwrap_or("");
    checks.push(check(
        "container",
        smoke.ok(),
        if smoke.ok() {
            format!("{smoke_image} ran: {first}")
        } else {
            format!("{smoke_image}: {}", smoke.one_line())
        },
    ));

    let bin = in_distro(&[INNER_BIN, "--help"], None, DISTRO_START)?;
    checks.push(check(
        "binary",
        bin.ok(),
        if bin.ok() {
            INNER_BIN.to_string()
        } else {
            format!("{INNER_BIN}: {}", bin.one_line())
        },
    ));
    if bin.ok() {
        checks.push(version_check(
            env!("CARGO_PKG_VERSION"),
            inner_version(INNER_BIN).as_deref(),
        ));
    }

    // Right after an install the task has just started and the service is
    // still waiting for dockerd, so its first status file gets some seconds.
    let _ = sh_in_distro(
        &format!(
            "i=0; until [ -s {INNER_STATUS} ]; do i=$((i + 1)); [ $i -ge {service_wait_secs} ] && break; sleep 1; done"
        ),
        None,
        DISTRO_START,
    );
    // The rest is the same doctor a Linux machine runs, inside the distribution.
    let inner = in_distro(&[INNER_BIN, "doctor", "--json"], None, DISTRO_START)?;
    let inner: Option<serde_json::Value> = serde_json::from_str(inner.text().trim()).ok();
    match &inner {
        Some(answer) => checks.extend(
            crate::cli::checks_from_json(&answer["checks"])
                .into_iter()
                // Docker was checked above, from the outside.
                .filter(|c| c.name != "docker"),
        ),
        None => checks.push(check(
            "config",
            false,
            "the binary in the distribution has no doctor",
        )),
    }

    let task = run("schtasks.exe", &["/Query", "/TN", TASK_NAME], None, SHORT);
    checks.push(match task {
        Ok(out) if out.ok() => soft("task", true, format!("{TASK_NAME} is registered")),
        Ok(_) => soft(
            "task",
            false,
            format!("{TASK_NAME} is not registered, so the worker does not start at logon"),
        )
        .coded("TASK_NOT_REGISTERED"),
        Err(e) => soft("task", false, e.to_string()),
    });
    checks.push(wsl_limits_check(
        &wsl_limits(
            host_memory_bytes(),
            host_cpus(),
            read_wslconfig().as_deref(),
            (None, None),
        ),
        vm_size(),
    ));
    if let Some(check) = programs_check(
        inner.as_ref().map(|v| &v["status"]["memory"]),
        host_processes,
    ) {
        checks.push(check);
    }
    if let Some((file, sparse)) = vhd_file() {
        checks.push(vhd_check(file, distro_disk_used(), sparse));
    }

    Ok((checks, inner))
}

/// The WSL2 disk file grows as images come and does not shrink when they go;
/// worth compacting by hand once it holds at least this much more than the
/// distribution uses, and twice as much.
pub(super) const VHD_SLACK_BYTES: u64 = 5 << 30;

/// The size of the WSL2 disk on Windows next to what the distribution uses.
/// A sparse disk gives freed space back by itself (the daily cleanup trims
/// it); one that is not is compacted by a person, with WSL stopped.
pub(crate) fn vhd_check(file: u64, used: Option<u64>, sparse: bool) -> Check {
    use crate::resources::human;
    let used_text = used
        .map(|u| format!(", {} of it in use", human(u)))
        .unwrap_or_default();
    let detail = format!("the WSL2 disk is {} on Windows{used_text}", human(file));
    match used {
        Some(used)
            if !sparse && file > used.saturating_mul(2) && file - used >= VHD_SLACK_BYTES =>
        {
            soft(
                "wsl-disk",
                false,
                format!("{detail}: {} could go back to Windows", human(file - used)),
            )
            .coded("WSL_DISK_TO_COMPACT")
        }
        _ => soft(
            "wsl-disk",
            true,
            if sparse {
                format!("{detail}; sparse, so freed space goes back to Windows by itself")
            } else {
                detail
            },
        ),
    }
}

/// The distribution's disk file: its size, and whether it is sparse.
#[cfg(windows)]
pub(super) fn vhd_file() -> Option<(u64, bool)> {
    use std::os::windows::fs::MetadataExt;
    pub(super) const FILE_ATTRIBUTE_SPARSE_FILE: u32 = 0x200;
    let meta = std::fs::metadata(data_dir().join("vhd").join("ext4.vhdx")).ok()?;
    Some((
        meta.len(),
        meta.file_attributes() & FILE_ATTRIBUTE_SPARSE_FILE != 0,
    ))
}

#[cfg(not(windows))]
pub(super) fn vhd_file() -> Option<(u64, bool)> {
    None
}

/// Bytes in use on the distribution's own disk.
pub(super) fn distro_disk_used() -> Option<u64> {
    let out = sh_in_distro("df -B1 --output=used / | tail -n 1", None, SHORT).ok()?;
    out.text().trim().parse().ok()
}

/// While the PC is what is short of memory, the programs holding the most
/// of it, read here on Windows. Shown at the PC, never put in the report.
pub(crate) fn programs_check(
    memory: Option<&serde_json::Value>,
    processes: impl FnOnce() -> Vec<(String, u64)>,
) -> Option<Check> {
    if memory?["short_of"].as_str() != Some("pc") {
        return None;
    }
    let top = crate::memory::top_programs(processes());
    (!top.is_empty()).then(|| {
        soft(
            "programs",
            false,
            format!(
                "using the most memory: {}",
                crate::memory::programs_text(&top)
            ),
        )
        .coded(crate::memory::PROGRAMS_CODE)
    })
}

// ---------------------------------------------------------------------------
// install
