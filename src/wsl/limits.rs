//! What WSL2 may take of the PC: `.wslconfig`, and `wsl limits`.

use super::*;

/// What WSL2 may take of a PC its owner is working on: about 40% of the RAM
/// and half the logical processors. Below 5 GiB of RAM the 40% is too little
/// to run Docker and one job, so the floor is 2 GiB or half the RAM.
/// Returns megabytes and processors.
pub(crate) fn wsl_budget(ram_bytes: u64, cpus: u64) -> (u64, u64) {
    pub(super) const MIB: u64 = 1024 * 1024;
    let ram_mb = ram_bytes / MIB;
    let memory = (ram_mb * 2 / 5).max(2048.min(ram_mb / 2));
    (memory, (cpus / 2).max(1))
}

/// Physical RAM of this PC. None when it cannot be read.
pub(crate) fn host_memory_bytes() -> Option<u64> {
    host_memory().map(|(total, _)| total)
}

/// Physical RAM of this PC and how much of it is available.
#[cfg(windows)]
pub(super) fn host_memory() -> Option<(u64, u64)> {
    #[repr(C)]
    struct MemoryStatusEx {
        length: u32,
        memory_load: u32,
        total_phys: u64,
        avail_phys: u64,
        total_page_file: u64,
        avail_page_file: u64,
        total_virtual: u64,
        avail_virtual: u64,
        avail_extended_virtual: u64,
    }
    extern "system" {
        fn GlobalMemoryStatusEx(buffer: *mut MemoryStatusEx) -> i32;
    }
    // SAFETY: the struct is the documented MEMORYSTATUSEX, zeroed, with its
    // own size in the first field as the call requires.
    unsafe {
        let mut status: MemoryStatusEx = std::mem::zeroed();
        status.length = std::mem::size_of::<MemoryStatusEx>() as u32;
        (GlobalMemoryStatusEx(&mut status) != 0).then_some((status.total_phys, status.avail_phys))
    }
}

#[cfg(not(windows))]
pub(super) fn host_memory() -> Option<(u64, u64)> {
    Some((
        crate::resources::memory_total()?,
        crate::resources::memory_available()?,
    ))
}

pub(crate) fn host_cpus() -> u64 {
    std::thread::available_parallelism()
        .map(|n| n.get() as u64)
        .unwrap_or(1)
}

/// `memory` and `processors` under `[wsl2]`, as written. Keys and the section
/// name are matched without case, as WSL does.
pub(crate) fn wslconfig_values(text: &str) -> (Option<String>, Option<String>) {
    let (mut memory, mut processors) = (None, None);
    let mut in_wsl2 = false;
    for line in text.lines().map(str::trim) {
        if line.starts_with('[') {
            in_wsl2 = line.eq_ignore_ascii_case("[wsl2]");
        } else if in_wsl2 && !line.starts_with('#') {
            if let Some((key, value)) = line.split_once('=') {
                let value = value.trim().to_string();
                match key.trim().to_ascii_lowercase().as_str() {
                    "memory" => memory = Some(value),
                    "processors" => processors = Some(value),
                    _ => {}
                }
            }
        }
    }
    (memory, processors)
}

/// `autoMemoryReclaim`, wherever the file sets it: WSL reads it under
/// `[experimental]`.
pub(crate) fn wslconfig_reclaim(text: &str) -> Option<String> {
    text.lines().map(str::trim).find_map(|line| {
        let (key, value) = line.split_once('=')?;
        (!line.starts_with('#') && key.trim().eq_ignore_ascii_case("automemoryreclaim"))
            .then(|| value.trim().to_string())
    })
}

/// The file with `autoMemoryReclaim=dropcache` under `[experimental]`, when
/// it does not set that key already: once the VM is idle, WSL2 drops its
/// file cache and gives the memory back to Windows. An owner's own value,
/// `disabled` included, is kept. Every other line stays where it was.
pub(crate) fn with_reclaim(existing: &str) -> String {
    if wslconfig_reclaim(existing).is_some() {
        return existing.to_string();
    }
    let newline = if existing.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let mut out: Vec<String> = existing.lines().map(str::to_string).collect();
    match out
        .iter()
        .position(|l| l.trim().eq_ignore_ascii_case("[experimental]"))
    {
        Some(at) => out.insert(at + 1, RECLAIM_LINE.to_string()),
        None => {
            out.push("[experimental]".to_string());
            out.push(RECLAIM_LINE.to_string());
        }
    }
    let mut text = out.join(newline);
    text.push_str(newline);
    text
}

pub(super) const RECLAIM_LINE: &str = "autoMemoryReclaim=dropcache";

/// The file with `memory` and `processors` set under `[wsl2]`. Every other
/// line, comment and section stays where it was.
pub(crate) fn merge_wslconfig(existing: &str, memory: &str, processors: u64) -> String {
    let newline = if existing.contains("\r\n") {
        "\r\n"
    } else {
        "\n"
    };
    let wanted = [
        ("memory", memory.to_string()),
        ("processors", processors.to_string()),
    ];
    let mut done = [false, false];
    let mut out: Vec<String> = Vec::new();
    let mut in_wsl2 = false;
    let mut seen_wsl2 = false;
    // Where the missing keys go: right under the [wsl2] line.
    let mut header_at = None;
    for line in existing.lines() {
        let trimmed = line.trim();
        if trimmed.starts_with('[') {
            in_wsl2 = trimmed.eq_ignore_ascii_case("[wsl2]");
            if in_wsl2 && !seen_wsl2 {
                seen_wsl2 = true;
                header_at = Some(out.len() + 1);
            }
        } else if in_wsl2 && !trimmed.starts_with('#') {
            if let Some((key, _)) = trimmed.split_once('=') {
                let key = key.trim().to_ascii_lowercase();
                if let Some(i) = wanted.iter().position(|(name, _)| *name == key) {
                    out.push(format!("{}={}", wanted[i].0, wanted[i].1));
                    done[i] = true;
                    continue;
                }
            }
        }
        out.push(line.to_string());
    }
    let missing: Vec<String> = wanted
        .iter()
        .zip(done)
        .filter(|(_, done)| !done)
        .map(|((key, value), _)| format!("{key}={value}"))
        .collect();
    match header_at {
        Some(at) => {
            for (i, line) in missing.into_iter().enumerate() {
                out.insert(at + i, line);
            }
        }
        None => {
            out.push("[wsl2]".to_string());
            out.extend(missing);
        }
    }
    let mut text = out.join(newline);
    text.push_str(newline);
    text
}

/// How the PC's `.wslconfig` stands against the budget.
#[derive(Debug, Clone, PartialEq, Eq)]
pub(crate) struct WslLimits {
    pub host_memory_bytes: Option<u64>,
    pub host_cpus: u64,
    /// The budget: megabytes and processors.
    pub budget: (u64, u64),
    /// What `.wslconfig` says now.
    pub memory: Option<String>,
    pub processors: Option<String>,
    /// `autoMemoryReclaim`. None: WSL2 keeps what jobs filled its cache
    /// with until it restarts.
    pub reclaim: Option<String>,
    /// Empty when the file keeps WSL2 inside the budget.
    pub problems: Vec<String>,
}

impl WslLimits {
    pub(super) fn within(&self) -> bool {
        self.problems.is_empty()
    }
}

/// `wanted` is what the operator asked for with flags; without it the budget
/// is worked out from the PC. A value in the file at or below the budget is
/// fine: the owner may have chosen less.
pub(crate) fn wsl_limits(
    ram_bytes: Option<u64>,
    cpus: u64,
    wslconfig: Option<&str>,
    wanted: (Option<u64>, Option<u64>),
) -> WslLimits {
    let worked_out = wsl_budget(ram_bytes.unwrap_or(8 * crate::resources::GIB), cpus);
    let budget = (
        wanted.0.unwrap_or(worked_out.0),
        wanted.1.unwrap_or(worked_out.1),
    );
    let (memory, processors) = wslconfig.map(wslconfig_values).unwrap_or_default();
    let mut problems = Vec::new();
    let memory_mb = memory
        .as_deref()
        .and_then(|m| crate::bytesize::parse_qty(m).ok())
        .map(|bytes| bytes as u64 / (1024 * 1024));
    match (&memory, memory_mb) {
        (None, _) => problems.push(format!(
            "no memory limit: WSL2 may take half of this PC's RAM; the budget is {}MB",
            budget.0
        )),
        (Some(text), None) => problems.push(format!("memory={text} is not a size WSL reads")),
        (Some(text), Some(mb)) if mb > budget.0 => problems.push(format!(
            "memory={text} is above the budget of {}MB",
            budget.0
        )),
        _ => {}
    }
    match (&processors, processors.as_deref().map(str::parse::<u64>)) {
        (None, _) => problems.push(format!(
            "no processor limit: WSL2 may use every processor; the budget is {}",
            budget.1
        )),
        (Some(text), Some(Ok(n))) if n > budget.1 => problems.push(format!(
            "processors={text} is above the budget of {}",
            budget.1
        )),
        (Some(text), Some(Err(_))) => problems.push(format!("processors={text} is not a number")),
        _ => {}
    }
    WslLimits {
        host_memory_bytes: ram_bytes,
        host_cpus: cpus,
        budget,
        memory,
        processors,
        reclaim: wslconfig.and_then(wslconfig_reclaim),
        problems,
    }
}

pub(super) const LIMITS_APPLY: &str =
    "`shutup-and-run wsl limits --apply` (it keeps every other line of \
     .wslconfig and saves the old file as .wslconfig.bak)";
/// Never run by this program: it stops every WSL distribution of the user.
pub(super) const WSL_RESTART: &str =
    "the limits take effect when WSL restarts: restart the PC, or run \
     `wsl --shutdown` at a moment when no other WSL work and no job is running";

pub(super) fn read_wslconfig() -> Option<String> {
    wslconfig_path().and_then(|path| std::fs::read_to_string(path).ok())
}

pub(super) fn parse_wsl_memory_mb(flags: &Flags, key: &str) -> WslResult<Option<u64>> {
    flags
        .get(key)
        .map(|raw| {
            let text = validate_wsl_memory(raw)?;
            crate::bytesize::parse_qty(&text)
                .map(|bytes| (bytes as u64 / (1024 * 1024)).max(1))
                .map_err(|e| err(format!("{key}: {e}")))
        })
        .transpose()
}

/// Write the budget into `.wslconfig`, and `autoMemoryReclaim` when it is
/// not set, keeping the rest of the file. With `budget` false only the
/// latter, so a size the owner chose below the budget stays. An existing
/// file is copied to `.wslconfig.bak` first.
pub(super) fn apply_wsl_limits(limits: &WslLimits, budget: bool) -> WslResult<PathBuf> {
    let path = wslconfig_path().ok_or_else(|| err("USERPROFILE is unset; no .wslconfig"))?;
    let old = std::fs::read_to_string(&path).ok();
    if old.is_some() {
        let backup = path.with_file_name(".wslconfig.bak");
        std::fs::copy(&path, &backup).map_err(|e| err(format!("{}: {e}", backup.display())))?;
    }
    let old = old.unwrap_or_default();
    let text = if budget {
        merge_wslconfig(&old, &format!("{}MB", limits.budget.0), limits.budget.1)
    } else {
        old
    };
    let text = with_reclaim(&text);
    std::fs::write(&path, text).map_err(|e| err(format!("{}: {e}", path.display())))?;
    Ok(path)
}

/// The doctor's line. `vm` is what the running VM has: bytes and processors.
pub(crate) fn wsl_limits_check(limits: &WslLimits, vm: Option<(u64, u64)>) -> Check {
    use crate::resources::human;
    let host = format!(
        "this PC: {}, {} processors; budget for WSL2: {}MB, {} processors",
        limits
            .host_memory_bytes
            .map(human)
            .unwrap_or_else(|| "RAM unknown".to_string()),
        limits.host_cpus,
        limits.budget.0,
        limits.budget.1
    );
    let now = vm
        .map(|(bytes, cpus)| format!("; the VM now has {}, {cpus} processors", human(bytes)))
        .unwrap_or_default();
    // `--apply` fixes the budget and the reclaim together, so the first line names both.
    let reclaim = if limits.reclaim.is_none() {
        "; no autoMemoryReclaim either"
    } else {
        ""
    };
    if !limits.within() {
        return soft(
            "wsl-limits",
            false,
            format!(
                ".wslconfig: {}{reclaim}. {host}{now}",
                limits.problems.join("; ")
            ),
        )
        .coded("WSL_LIMITS_ABOVE_BUDGET");
    }
    // The file is right. Is the VM still running on what it had before?
    let budget_bytes = limits.budget.0 * 1024 * 1024;
    if let Some((bytes, cpus)) = vm {
        if bytes > budget_bytes + budget_bytes / 10 || cpus > limits.budget.1 {
            return soft(
                "wsl-limits",
                false,
                format!(".wslconfig is within the budget, but not in effect yet. {host}{now}"),
            )
            .coded("WSL_LIMITS_NOT_IN_EFFECT");
        }
    }
    if limits.reclaim.is_none() {
        return soft(
            "wsl-limits",
            false,
            format!(
                ".wslconfig does not set autoMemoryReclaim: WSL2 keeps the memory jobs filled its cache with until it restarts. {host}{now}"
            ),
        )
        .coded("WSL_MEMORY_NOT_RECLAIMED");
    }
    soft("wsl-limits", true, format!("{host}{now}"))
}

pub(super) fn vm_size() -> Option<(u64, u64)> {
    let out = sh_in_distro("grep MemTotal: /proc/meminfo; nproc", None, SHORT).ok()?;
    let text = out.text();
    let bytes = crate::resources::meminfo_field(&text, "MemTotal:")?;
    let cpus = text.lines().last()?.trim().parse().ok()?;
    Some((bytes, cpus))
}

pub(super) fn limits_cli(args: &[String]) -> WslResult<ExitCode> {
    let flags = parse_flags(args, &["--memory", "--processors"], &["--apply", "--json"])?;
    let wanted = (
        parse_wsl_memory_mb(&flags, "--memory")?,
        flags
            .get("--processors")
            .map(|_| parse_count(&flags, "--processors", 1, 1..=256))
            .transpose()?,
    );
    let read = || {
        wsl_limits(
            host_memory_bytes(),
            host_cpus(),
            read_wslconfig().as_deref(),
            wanted,
        )
    };
    let mut limits = read();
    let mut applied = None;
    // With a size given, --apply sets exactly that, even downwards or upwards.
    let explicit = wanted.0.is_some() || wanted.1.is_some();
    if flags.has("--apply") && (!limits.within() || explicit) {
        applied = Some(apply_wsl_limits(&limits, true)?);
        limits = read();
    } else if flags.has("--apply") && limits.reclaim.is_none() {
        applied = Some(apply_wsl_limits(&limits, false)?);
        limits = read();
    }
    let path = wslconfig_path();
    if flags.has("--json") {
        println!(
            "{}",
            serde_json::json!({
                "ok": limits.within(),
                "error": (!limits.within()).then(|| limits.problems.join("; ")),
                "host": {"memory_bytes": limits.host_memory_bytes, "cpus": limits.host_cpus},
                "budget": {"memory_mb": limits.budget.0, "processors": limits.budget.1},
                "wslconfig": {
                    "path": path,
                    "memory": limits.memory,
                    "processors": limits.processors,
                    "auto_memory_reclaim": limits.reclaim,
                },
                "applied": applied.is_some(),
                "restart_needed": applied.is_some(),
                "fix": (!limits.within()).then_some(LIMITS_APPLY),
                "note": WSL_RESTART,
            })
        );
    } else {
        let check = wsl_limits_check(&limits, None);
        println!("{}", report(std::slice::from_ref(&check)).0.trim_end());
        println!(
            ".wslconfig now: memory={}, processors={}, autoMemoryReclaim={}",
            limits.memory.as_deref().unwrap_or("(not set)"),
            limits.processors.as_deref().unwrap_or("(not set)"),
            limits.reclaim.as_deref().unwrap_or("(not set)")
        );
        if let Some(path) = &applied {
            println!("wrote {}. {WSL_RESTART}", path.display());
        }
    }
    Ok(ExitCode::from(if limits.within() { 0 } else { 1 }))
}

// ---------------------------------------------------------------------------
// Checksums and downloads
