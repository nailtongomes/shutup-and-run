//! The log of a container that is not a job, when nothing bounds it (1.0.0):
//! Docker writes it for good, and one of 23 GB filled a server's disk and
//! stopped its jobs. A server frees all but the end of one that takes more
//! than `container_log_limit`.
//!
//! The space is given back where the file is, as a hole at its start: the
//! container goes on, is not restarted and not recreated, and loses nothing
//! it prints meanwhile. **The file is never truncated**: the daemon keeps its
//! size in memory, and on a shorter one `docker logs --tail` never ends and
//! holds a CPU of the daemon until the daemon itself restarts (seen on
//! Docker 29). With the size as it was, `--tail` and `-f` answer; a read from
//! the start (no `--tail`, `--since`) finds the hole and gives nothing.
//!
//! Only the daemon's own `json-file` of that container is taken: the path
//! must be the one Docker gives, with the container's id in it twice, and a
//! plain file. Anything else is left, and so is a file system with no holes.

use std::fs::{File, Metadata};
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// The end of a log that stays, and is also copied to [`dir`].
pub const KEEP_BYTES: u64 = 10 * 1024 * 1024;
/// Kept for as long as the logs of the jobs.
pub const KEEP_SECS: u64 = crate::joblogs::KEEP_SECS;
/// Of one container: one that prints without end does not fill the disk
/// with what is kept of it.
const KEEP_FILES: usize = 3;
/// The least a limit may be: under it a healthy log would be cut.
pub const MIN_LIMIT: u64 = 50 * 1024 * 1024;

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Cut {
    pub before: u64,
    pub freed: u64,
    /// Its end is in [`dir`].
    pub kept: bool,
}

/// `<history dir>/container-logs`.
pub fn dir(history: &Path) -> PathBuf {
    crate::joblogs::dir(history).with_file_name("container-logs")
}

/// Whether `path` is where Docker writes the log of container `id`.
fn is_its_log(path: &Path, id: &str) -> bool {
    id.len() == 64
        && id.bytes().all(|b| b.is_ascii_hexdigit())
        && path.is_absolute()
        && path.file_name().and_then(|n| n.to_str()) == Some(&format!("{id}-json.log"))
        && path
            .parent()
            .and_then(Path::file_name)
            .and_then(|n| n.to_str())
            == Some(id)
}

/// What a file takes on the disk: less than its size where it has a hole.
pub fn on_disk(meta: &Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.len().min(meta.blocks().saturating_mul(512))
    }
    #[cfg(not(unix))]
    meta.len()
}

/// Gives the first `len` bytes of `file` back to the disk; its size stays.
#[cfg(target_os = "linux")]
fn hole(file: &File, len: u64) -> std::io::Result<()> {
    use std::os::fd::AsRawFd;
    let mode = libc::FALLOC_FL_PUNCH_HOLE | libc::FALLOC_FL_KEEP_SIZE;
    let len = libc::off_t::try_from(len).map_err(std::io::Error::other)?;
    // SAFETY: the descriptor is open for as long as `file` is borrowed, and
    // the call takes no memory of ours.
    match unsafe { libc::fallocate(file.as_raw_fd(), mode, 0, len) } {
        0 => Ok(()),
        _ => Err(std::io::Error::last_os_error()),
    }
}

#[cfg(not(target_os = "linux"))]
fn hole(_: &File, _: u64) -> std::io::Result<()> {
    Err(std::io::ErrorKind::Unsupported.into())
}

/// Frees the log at `path` but its end when it takes more than `limit`. None
/// when it does not, or is not there.
pub fn cut(
    path: &Path,
    id: &str,
    limit: u64,
    keep: &Path,
    now: i64,
) -> std::io::Result<Option<Cut>> {
    if !is_its_log(path, id) {
        return Err(std::io::Error::other("not the log Docker keeps"));
    }
    let meta = match std::fs::symlink_metadata(path) {
        Ok(meta) => meta,
        Err(e) if e.kind() == std::io::ErrorKind::NotFound => return Ok(None),
        Err(e) => return Err(e),
    };
    if !meta.is_file() {
        return Err(std::io::Error::other("not a plain file"));
    }
    if on_disk(&meta) <= limit.max(MIN_LIMIT) {
        return Ok(None);
    }
    free(path, id, keep, now).map(Some)
}

fn free(path: &Path, id: &str, keep: &Path, now: i64) -> std::io::Result<Cut> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(path)?;
    let meta = file.metadata()?;
    let (before, start) = (on_disk(&meta), meta.len().saturating_sub(KEEP_BYTES));
    file.seek(SeekFrom::Start(start))?;
    let mut end = Vec::new();
    (&file).take(KEEP_BYTES).read_to_end(&mut end)?;
    // From the start of a line, and the line break before it stays: Docker
    // looks for it from the end. A line longer than all of it stays as it is.
    let line = end.iter().position(|b| *b == b'\n');
    let (first, end) = match line {
        Some(at) if start > 0 && at + 1 < end.len() => (start + at as u64, &end[at + 1..]),
        _ => (start, &end[..]),
    };
    // Copied first. On a disk with no room even for that, the cut makes it.
    let name = format!("{}-{now}.log", &id[..12]);
    let mut kept = save(keep, &name, end).is_ok();
    if let Err(err) = hole(&file, first) {
        let _ = std::fs::remove_file(keep.join(&name));
        return Err(err);
    }
    if !kept {
        kept = save(keep, &name, end).is_ok();
    }
    drop_older(keep, &id[..12]);
    Ok(Cut {
        before,
        freed: before.saturating_sub(on_disk(&file.metadata()?)),
        kept,
    })
}

fn save(dir: &Path, name: &str, text: &[u8]) -> std::io::Result<()> {
    std::fs::create_dir_all(dir)?;
    let mut options = std::fs::OpenOptions::new();
    options.write(true).create(true).truncate(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
        std::fs::set_permissions(dir, std::fs::Permissions::from_mode(0o700))?;
        options.mode(0o600);
    }
    let path = dir.join(name);
    let mut file = options.open(&path)?;
    file.write_all(text).inspect_err(|_| {
        let _ = std::fs::remove_file(&path);
    })
}

/// The kept files of `short`, the newest first, without the last ones.
fn drop_older(dir: &Path, short: &str) {
    let mut names: Vec<_> = std::fs::read_dir(dir)
        .into_iter()
        .flatten()
        .flatten()
        .map(|e| e.file_name().to_string_lossy().into_owned())
        .filter(|name| name.starts_with(&format!("{short}-")) && name.ends_with(".log"))
        .collect();
    names.sort_by(|a, b| b.cmp(a));
    for name in names.iter().skip(KEEP_FILES) {
        let _ = std::fs::remove_file(dir.join(name));
    }
}

/// Deletes what was kept for longer than [`KEEP_SECS`].
pub fn purge(dir: &Path, now: SystemTime) {
    for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
        let old = entry
            .metadata()
            .ok()
            .filter(|m| m.is_file())
            .and_then(|m| m.modified().ok())
            .and_then(|at| now.duration_since(at).ok())
            .is_some_and(|age| age > Duration::from_secs(KEEP_SECS));
        if old {
            let _ = std::fs::remove_file(entry.path());
        }
    }
}

#[cfg(all(test, target_os = "linux"))]
pub(crate) mod tests {
    use super::*;

    const LAST: &str = "{\"log\":\"the last line\\n\"}\n";

    /// A container's log as Docker lays it out, `bytes` long, all of it on
    /// the disk. Its folder, its id and its path.
    pub(crate) fn docker_log(tag: &str, bytes: u64) -> (PathBuf, String, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "shutup-and-run-cut-{tag}-{}",
            crate::launcher::random_id()
        ));
        let id = "0123456789abcdef".repeat(4);
        let path = root.join(&id).join(format!("{id}-json.log"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut text = "{\"log\":\"a line\\n\"}\n".repeat(bytes as usize / 19 + 1);
        text.truncate(bytes as usize - LAST.len() - 1);
        std::fs::write(&path, text + "\n" + LAST).unwrap();
        (root, id, path)
    }

    #[test]
    fn a_log_over_the_limit_gives_its_space_back_and_keeps_its_size_and_its_end() {
        let big = MIN_LIMIT + 5;
        let (root, id, path) = docker_log("big", big);
        let keep = root.join("kept");
        // Docker has it open to append all the while.
        let mut docker = std::fs::OpenOptions::new()
            .append(true)
            .open(&path)
            .unwrap();
        assert_eq!(cut(&path, &id, big, &keep, 5).unwrap(), None, "not over it");
        let done = cut(&path, &id, MIN_LIMIT, &keep, 5).unwrap().unwrap();
        assert!(done.kept && done.before == big);
        let left = on_disk(&std::fs::metadata(&path).unwrap());
        assert_eq!(done.freed, big - left);
        assert!(left <= KEEP_BYTES + 65_536, "{left}");
        docker.write_all(b"next\n").unwrap();
        // The size Docker remembers, a hole, then whole lines.
        let text = std::fs::read(&path).unwrap();
        assert_eq!(text.len() as u64, big + 5);
        let hole = text.iter().position(|b| *b != 0).unwrap();
        assert_eq!(&text[hole..hole + 9], b"\n{\"log\":\"");
        assert!(text.ends_with(format!("{LAST}next\n").as_bytes()));
        let kept = keep.join(format!("{}-5.log", &id[..12]));
        assert_eq!(
            std::fs::read(&kept).unwrap(),
            text[hole + 1..text.len() - 5]
        );
        use std::os::unix::fs::PermissionsExt;
        let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
        assert_eq!((mode(&keep), mode(&kept)), (0o700, 0o600));
        // Again at once: nothing to do, for all its size.
        assert_eq!(cut(&path, &id, MIN_LIMIT, &keep, 6).unwrap(), None);
        purge(&keep, SystemTime::now());
        assert!(kept.exists());
        purge(
            &keep,
            SystemTime::now() + Duration::from_secs(KEEP_SECS + 60),
        );
        assert!(!kept.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_log_with_nowhere_to_copy_its_end_is_still_cut_and_only_a_few_are_kept() {
        let (root, id, path) = docker_log("full", MIN_LIMIT + 5);
        // A file where the folder would be: nothing can be written there.
        let keep = root.join("kept");
        std::fs::write(&keep, b"x").unwrap();
        let done = cut(&path, &id, MIN_LIMIT, &keep, 5).unwrap().unwrap();
        assert!(!done.kept && done.freed > MIN_LIMIT - 2 * KEEP_BYTES);
        std::fs::remove_file(&keep).unwrap();
        std::fs::create_dir(&keep).unwrap();
        std::fs::write(keep.join("another-1.log"), b"x").unwrap();
        for now in 10..16 {
            free(&path, &id, &keep, now).unwrap();
        }
        assert_eq!(std::fs::read_dir(&keep).unwrap().count(), KEEP_FILES + 1);
        assert!(keep.join(format!("{}-15.log", &id[..12])).exists());
        std::fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn what_is_not_that_containers_own_log_is_left_alone() {
        let (root, id, path) = docker_log("other", MIN_LIMIT + 5);
        let keep = root.join("kept");
        let try_it = |path: &Path, id: &str| cut(path, id, MIN_LIMIT, &keep, 5);
        // Another name, another container, a short id, a relative path.
        let elsewhere = root.join("service.log");
        std::fs::copy(&path, &elsewhere).unwrap();
        assert!(try_it(&elsewhere, &id).is_err());
        assert!(try_it(&path, &"f".repeat(64)).is_err());
        assert!(try_it(&path, "0123456789ab").is_err());
        let relative = PathBuf::from(&id).join(format!("{id}-json.log"));
        assert!(try_it(&relative, &id).is_err());
        // Gone meanwhile.
        let gone = "a".repeat(64);
        let away = root.join(&gone).join(format!("{gone}-json.log"));
        assert_eq!(try_it(&away, &gone).unwrap(), None);
        std::fs::create_dir(root.join(&gone)).unwrap();
        std::os::unix::fs::symlink(&elsewhere, &away).unwrap();
        assert!(try_it(&away, &gone).is_err(), "a link");
        for file in [&path, &elsewhere] {
            let meta = std::fs::metadata(file).unwrap();
            assert_eq!(on_disk(&meta), MIN_LIMIT + 5);
        }
        assert!(!keep.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
