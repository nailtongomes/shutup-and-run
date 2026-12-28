//! What the machine has left, read when a job asks to start. No daemon and no
//! history: two small reads per admission.
//!
//! On Windows these numbers are the WSL2 VM's, not the PC's. The VM can have
//! memory free while Windows itself is short, and the other way round. The
//! check keeps a job from starting into a full VM; `.wslconfig` is what keeps
//! the VM small on the PC.

use std::path::Path;

pub const GIB: u64 = 1024 * 1024 * 1024;

/// The shared-PC defaults. Memory figures shrink on a small machine, see
/// `shared_pc_memory`.
pub const SHARED_PC_CPUS: f64 = 1.0;
/// 1.5 GiB, the server's per-job figure too: a browser job of the usual
/// image runs in 1 GiB and peaks near 1.3 GiB (it was 2 GiB).
pub const SHARED_PC_MEMORY: u64 = 3 * GIB / 2;
pub const SHARED_PC_MIN_DISK: u64 = 5 * GIB;

/// Per-job memory, and the free memory a new job needs, on a shared PC:
/// 1.5 GiB, or half of what the machine (the WSL2 VM) has when that is
/// less, under 3 GiB. A machine that reports nothing gets the 1.5 GiB.
pub fn shared_pc_memory(total: Option<u64>) -> u64 {
    match total {
        Some(total) => SHARED_PC_MEMORY.min(total / 2),
        None => SHARED_PC_MEMORY,
    }
}

/// Where a memory figure in force came from when the config does not set
/// it: the profile's own default, or half of a machine too small for it.
/// Shown beside the figure by the doctor, `status`, `config show` and the
/// local page, so the number is never a mystery.
#[derive(Clone, Copy, Debug, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
#[serde(rename_all = "snake_case")]
pub enum MemoryDefault {
    Profile,
    HalfOfMachine,
}

/// Which of the two `shared_pc_memory` gives for this machine.
pub fn shared_pc_memory_default(total: Option<u64>) -> MemoryDefault {
    match total {
        Some(total) if total / 2 < SHARED_PC_MEMORY => MemoryDefault::HalfOfMachine,
        _ => MemoryDefault::Profile,
    }
}

/// The server defaults (`resource_profile = "server"`): a Linux machine that
/// does nothing but run jobs, many at once. Per job 1 CPU, 1.5 GiB and a
/// 1 GiB `/dev/shm` (a browser needs it), 10 GiB of disk free for a new
/// one, and at most 5 starting at the same time.
pub const SERVER_CPUS: f64 = 1.0;
pub const SERVER_JOB_MEMORY: u64 = 3 * GIB / 2;
pub const SERVER_JOB_SHM: u64 = GIB;
pub const SERVER_MIN_DISK: u64 = 10 * GIB;
pub const SERVER_MAX_STARTING: usize = 5;

/// The memory a server keeps for itself (the kernel, Docker, this process):
/// a sixteenth of it, at least 2 GiB and at most 8 GiB. 8 GiB of 128. On one
/// of 8 GiB or less, 1 GiB (0.4.9): 2 GiB of 6 left room for two jobs.
/// A machine that reports nothing keeps 4 GiB.
pub fn server_min_free_memory(total: Option<u64>) -> u64 {
    match total {
        Some(total) if total <= 8 * GIB => GIB,
        Some(total) => (total / 16).clamp(2 * GIB, 8 * GIB),
        None => 4 * GIB,
    }
}

/// What a Windows server keeps (0.4.2): a tenth of it, 512 MiB to 2 GiB.
/// Its `available` is what is left after Windows itself, which on a VM of
/// 5 GB leaves about 2 GiB: the 2 GiB of a Linux server would refuse jobs
/// on a machine that is doing nothing.
pub fn windows_server_min_free_memory(total: Option<u64>) -> u64 {
    match total {
        Some(total) => (total / 10).clamp(GIB / 2, 2 * GIB),
        None => GIB,
    }
}

/// What a script may use on a Windows server (0.4.2): the machine shared by
/// its slots (`max_slots`), never under a Linux server's 1 CPU and
/// 1.5 GiB. There one job is one browser; a script may open three.
pub fn windows_server_job(
    total: Option<u64>,
    cpus: usize,
    slots: usize,
    min_free: u64,
) -> (f64, u64) {
    let slots = slots.max(1);
    let share = (cpus as f64 / slots as f64 * 100.0).floor() / 100.0;
    let memory = total.map_or(0, |t| t.saturating_sub(min_free) / slots as u64);
    (share.max(SERVER_CPUS), memory.max(SERVER_JOB_MEMORY))
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Free {
    pub memory: Option<u64>,
    pub disk: Option<u64>,
}

/// Why a job cannot start now. It can later, with nothing changed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Shortage {
    pub resource: &'static str,
    pub free_bytes: u64,
    pub needed_bytes: u64,
}

impl std::fmt::Display for Shortage {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        write!(
            f,
            "low on {}: {} free, {} needed",
            self.resource,
            human(self.free_bytes),
            human(self.needed_bytes)
        )
    }
}

/// A minimum of zero is off. A reading that is missing does not block:
/// the check protects a machine it can measure and does not stop one it cannot.
pub fn shortage(free: Free, min_memory: u64, min_disk: u64) -> Option<Shortage> {
    let short = |resource, free: Option<u64>, needed: u64| {
        free.filter(|free| needed > 0 && *free < needed)
            .map(|free| Shortage {
                resource,
                free_bytes: free,
                needed_bytes: needed,
            })
    };
    short("memory", free.memory, min_memory).or_else(|| short("disk", free.disk, min_disk))
}

pub fn read(disk_path: &Path) -> Free {
    Free {
        memory: memory_available(),
        disk: disk_free(disk_path),
    }
}

/// `MemTotal` of `/proc/meminfo`. None where that file does not exist.
/// On Windows (a server without WSL, 0.2.51), the physical memory.
pub fn memory_total() -> Option<u64> {
    #[cfg(windows)]
    return windows_memory().map(|(total, _)| total);
    #[cfg(not(windows))]
    meminfo("MemTotal:")
}

/// `MemAvailable`: what a new program could take without swapping. On
/// Windows, the available physical memory.
pub fn memory_available() -> Option<u64> {
    #[cfg(windows)]
    return windows_memory().map(|(_, available)| available);
    #[cfg(not(windows))]
    meminfo("MemAvailable:")
}

#[cfg(windows)]
fn windows_memory() -> Option<(u64, u64)> {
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

#[cfg_attr(windows, allow(dead_code))]
fn meminfo(field: &str) -> Option<u64> {
    let text = std::fs::read_to_string("/proc/meminfo").ok()?;
    meminfo_field(&text, field)
}

pub(crate) fn meminfo_field(text: &str, field: &str) -> Option<u64> {
    let line = text.lines().find(|line| line.starts_with(field))?;
    let kib: u64 = line.split_whitespace().nth(1)?.parse().ok()?;
    kib.checked_mul(1024)
}

/// Tells the disk which blocks are free (`fstrim /`), so a sparse WSL2
/// disk hands them back to Windows. A failure only goes to the log.
pub fn trim_disk() {
    match std::process::Command::new("fstrim").arg("/").output() {
        Ok(out) if out.status.success() => {}
        Ok(out) => tracing::warn!(
            stderr = %String::from_utf8_lossy(&out.stderr).trim(),
            "fstrim failed"
        ),
        Err(err) => tracing::warn!(error = %err, "fstrim could not run"),
    }
}

/// Where Docker keeps images: the `data-root` of `/etc/docker/daemon.json`,
/// or the usual place; otherwise the folder given (the job history's).
/// shortcut: a `--data-root` on dockerd's command line is not looked up.
/// Upgrade to `docker info` if a machine sets it that way.
pub fn disk_path(fallback: &Path) -> std::path::PathBuf {
    let configured = std::fs::read_to_string("/etc/docker/daemon.json")
        .ok()
        .and_then(|text| data_root(&text));
    for docker in configured
        .iter()
        .map(|p| p.as_path())
        .chain([Path::new("/var/lib/docker")])
    {
        if docker.exists() {
            return docker.to_path_buf();
        }
    }
    fallback
        .parent()
        .filter(|p| !p.as_os_str().is_empty())
        .unwrap_or(Path::new("."))
        .to_path_buf()
}

/// `data-root` (or `graph`, its name before Docker 17.05) from a
/// `daemon.json`. None when the file does not set an absolute one.
pub(crate) fn data_root(daemon_json: &str) -> Option<std::path::PathBuf> {
    let value: serde_json::Value = serde_json::from_str(daemon_json).ok()?;
    ["data-root", "graph"]
        .iter()
        .find_map(|key| value[key].as_str())
        // A Linux path, also when the test runs on Windows.
        .filter(|p| p.starts_with('/'))
        .map(std::path::PathBuf::from)
}

/// Bytes an unprivileged process could still write under `path`.
#[cfg(unix)]
pub fn disk_free(path: &Path) -> Option<u64> {
    filesystem(path).map(|(bytes, _)| bytes)
}
#[cfg(unix)]
pub(crate) fn free_inodes(path: &Path) -> Option<u64> {
    filesystem(path).and_then(|(_, n)| n)
}
#[cfg(not(unix))]
pub(crate) fn free_inodes(_path: &Path) -> Option<u64> {
    None
}
#[cfg(unix)]
#[allow(clippy::unnecessary_cast)]
fn filesystem(path: &Path) -> Option<(u64, Option<u64>)> {
    use std::os::unix::ffi::OsStrExt;
    let path = std::ffi::CString::new(path.as_os_str().as_bytes()).ok()?;
    let mut stat = std::mem::MaybeUninit::<libc::statvfs>::uninit();
    // SAFETY: `path` is a NUL-terminated string and `stat` is room for one
    // statvfs, which is read only after the call says it filled it.
    let stat = unsafe {
        if libc::statvfs(path.as_ptr(), stat.as_mut_ptr()) != 0 {
            return None;
        }
        stat.assume_init()
    };
    Some((
        (stat.f_bavail as u64).checked_mul(stat.f_frsize as u64)?,
        (stat.f_files > 0).then_some(stat.f_favail as u64),
    ))
}

/// Bytes this user could still write on the drive that holds `path`.
#[cfg(windows)]
pub fn disk_free(path: &Path) -> Option<u64> {
    use std::os::windows::ffi::OsStrExt;
    extern "system" {
        fn GetDiskFreeSpaceExW(
            directory: *const u16,
            free_to_caller: *mut u64,
            total: *mut u64,
            free: *mut u64,
        ) -> i32;
    }
    let wide: Vec<u16> = path
        .as_os_str()
        .encode_wide()
        .chain(std::iter::once(0))
        .collect();
    let mut available = 0u64;
    // SAFETY: a NUL-terminated path and one u64 to fill; the two totals are
    // optional and passed as null. Read only when the call succeeded.
    let ok = unsafe {
        GetDiskFreeSpaceExW(
            wide.as_ptr(),
            &mut available,
            std::ptr::null_mut(),
            std::ptr::null_mut(),
        ) != 0
    };
    ok.then_some(available)
}

#[cfg(not(any(unix, windows)))]
pub fn disk_free(_path: &Path) -> Option<u64> {
    None
}

/// `2.0 GiB`, `512 MiB`.
pub fn human(bytes: u64) -> String {
    if bytes >= GIB {
        format!("{:.1} GiB", bytes as f64 / GIB as f64)
    } else {
        format!("{} MiB", bytes / (1024 * 1024))
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_windows_servers_script_gets_the_machine_by_its_slots() {
        let total = Some(5120 * 1024 * 1024);
        let free = windows_server_min_free_memory(total);
        assert_eq!(free, GIB / 2);
        // One slot of a VM of 5 GiB and 2 processors: all of it but that.
        assert_eq!(
            windows_server_job(total, 2, 1, free),
            (2.0, 4608 * 1024 * 1024)
        );
        // Never under a Linux server's job, however many the slots.
        assert_eq!(
            windows_server_job(total, 2, 6, free),
            (SERVER_CPUS, SERVER_JOB_MEMORY)
        );
        assert_eq!(windows_server_job(Some(33 * GIB), 8, 3, GIB).0, 2.66);
        assert_eq!(windows_server_min_free_memory(Some(64 * GIB)), 2 * GIB);
        assert_eq!(windows_server_min_free_memory(None), GIB);
        assert_eq!(
            windows_server_job(None, 4, 1, GIB),
            (4.0, SERVER_JOB_MEMORY)
        );
    }

    #[test]
    fn the_disk_checked_is_where_docker_keeps_its_images() {
        assert_eq!(
            data_root(r#"{"data-root": "/srv/docker", "log-level": "warn"}"#),
            Some(std::path::PathBuf::from("/srv/docker"))
        );
        assert_eq!(
            data_root(r#"{"graph": "/mnt/d"}"#),
            Some(std::path::PathBuf::from("/mnt/d"))
        );
        assert_eq!(data_root(r#"{"data-root": "docker"}"#), None);
        assert_eq!(data_root(r#"{"log-level": "warn"}"#), None);
        assert_eq!(data_root("not json"), None);
    }

    #[test]
    fn a_small_machine_gets_a_smaller_job() {
        let job = 3 * GIB / 2;
        assert_eq!(shared_pc_memory(None), job);
        assert_eq!(shared_pc_memory(Some(16 * GIB)), job);
        // The VM of an 8 GiB PC at 40%: 3276 MiB, room for the full figure.
        assert_eq!(shared_pc_memory(Some(3276 * 1024 * 1024)), job);
        assert_eq!(shared_pc_memory(Some(3 * GIB)), job);
        // Under 3 GiB, half of it: the VM of a 4 GiB PC.
        assert_eq!(shared_pc_memory(Some(2 * GIB)), GIB);
        for total in [None, Some(16 * GIB), Some(3 * GIB)] {
            assert_eq!(shared_pc_memory_default(total), MemoryDefault::Profile);
        }
        assert_eq!(
            shared_pc_memory_default(Some(3 * GIB - 1)),
            MemoryDefault::HalfOfMachine
        );
    }

    #[test]
    fn a_shortage_names_the_resource_and_zero_or_unknown_never_blocks() {
        let free = Free {
            memory: Some(GIB),
            disk: Some(10 * GIB),
        };
        assert_eq!(shortage(free, GIB, 5 * GIB), None);
        let low = shortage(free, 2 * GIB, 5 * GIB).unwrap();
        assert_eq!(low.resource, "memory");
        assert_eq!(
            low.to_string(),
            "low on memory: 1.0 GiB free, 2.0 GiB needed"
        );
        let low = shortage(free, GIB, 20 * GIB).unwrap();
        assert_eq!((low.resource, low.free_bytes), ("disk", 10 * GIB));
        assert_eq!(shortage(free, 0, 0), None);
        let unknown = Free {
            memory: None,
            disk: None,
        };
        assert_eq!(shortage(unknown, 2 * GIB, 5 * GIB), None);
    }

    #[test]
    fn meminfo_is_read_in_bytes() {
        let text = "MemTotal:        3145728 kB\nMemFree:  1 kB\nMemAvailable:    1048576 kB\n";
        assert_eq!(meminfo_field(text, "MemTotal:"), Some(3 * GIB));
        assert_eq!(meminfo_field(text, "MemAvailable:"), Some(GIB));
        assert_eq!(meminfo_field(text, "Nope:"), None);
    }

    #[cfg(unix)]
    #[test]
    fn the_disk_of_a_real_folder_is_measured() {
        assert!(disk_free(Path::new("/")).is_some());
        assert!(disk_free(Path::new("/no/such/folder")).is_none());
    }
}
