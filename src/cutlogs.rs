//! The log of a container that is not a job, when nothing bounds it (1.0.0):
//! Docker writes it for good, and one of 23 GB filled a server's disk and
//! stopped its jobs. A server empties one past `container_log_limit`, after
//! keeping its end.
//!
//! The file is emptied where it is, as `docker logs` allows: the container
//! goes on, is not restarted and not recreated. Docker opens it to append,
//! so what comes next starts a new file. Only the daemon's own `json-file`
//! of that container is taken: the path must be the one Docker gives, with
//! the container's id in it twice, and a plain file. Anything else is left.
//! What was printed between the copy and the cut is lost, and so is all
//! that came before the end that is kept.

use std::io::{Read, Seek, SeekFrom, Write};
use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// The end of a log that is kept.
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

/// Empties the log at `path` when it is over `limit`. None when it is not,
/// or is not there.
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
    if meta.len() <= limit.max(MIN_LIMIT) {
        return Ok(None);
    }
    empty(path, id, keep, now).map(Some)
}

fn empty(path: &Path, id: &str, keep: &Path, now: i64) -> std::io::Result<Cut> {
    let mut options = std::fs::OpenOptions::new();
    options.read(true).write(true);
    #[cfg(unix)]
    {
        use std::os::unix::fs::OpenOptionsExt;
        options.custom_flags(libc::O_NOFOLLOW);
    }
    let mut file = options.open(path)?;
    let before = file.metadata()?.len();
    file.seek(SeekFrom::Start(before.saturating_sub(KEEP_BYTES)))?;
    let mut end = Vec::new();
    (&file).take(KEEP_BYTES).read_to_end(&mut end)?;
    // From the start of a line. A line longer than all of it stays as it is.
    let end = match end.iter().position(|b| *b == b'\n') {
        Some(at) if before > KEEP_BYTES && at + 1 < end.len() => &end[at + 1..],
        _ => &end[..],
    };
    // Kept first. On a disk with no room even for that, the cut makes it.
    let name = format!("{}-{now}.log", &id[..12]);
    let mut kept = save(keep, &name, end).is_ok();
    file.set_len(0)?;
    if !kept {
        kept = save(keep, &name, end).is_ok();
    }
    let after = std::fs::metadata(path).map_or(0, |m| m.len());
    drop_older(keep, &id[..12]);
    Ok(Cut {
        before,
        freed: before.saturating_sub(after),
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

#[cfg(test)]
pub(crate) mod tests {
    use super::*;

    /// A container's log as Docker lays it out, `bytes` long and sparse but
    /// for its last line. Its folder, its id and its path.
    pub(crate) fn docker_log(tag: &str, bytes: u64) -> (PathBuf, String, PathBuf) {
        let root = std::env::temp_dir().join(format!(
            "shutup-and-run-cut-{tag}-{}",
            crate::launcher::random_id()
        ));
        let id = "0123456789abcdef".repeat(4);
        let path = root.join(&id).join(format!("{id}-json.log"));
        std::fs::create_dir_all(path.parent().unwrap()).unwrap();
        let mut file = std::fs::File::create(&path).unwrap();
        let end = b"\n{\"log\":\"the last line\\n\"}\n";
        file.set_len(bytes - end.len() as u64).unwrap();
        file.seek(SeekFrom::End(0)).unwrap();
        file.write_all(end).unwrap();
        (root, id, path)
    }

    #[test]
    fn a_log_over_the_limit_is_emptied_where_it_is_and_its_end_is_kept() {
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
        assert_eq!(
            done,
            Cut {
                before: big,
                freed: big,
                kept: true
            }
        );
        docker.write_all(b"next\n").unwrap();
        assert_eq!(std::fs::read(&path).unwrap(), b"next\n");
        let kept = keep.join(format!("{}-5.log", &id[..12]));
        assert_eq!(
            std::fs::read(&kept).unwrap(),
            b"{\"log\":\"the last line\\n\"}\n"
        );
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = |p: &Path| std::fs::metadata(p).unwrap().permissions().mode() & 0o777;
            assert_eq!((mode(&keep), mode(&kept)), (0o700, 0o600));
        }
        // Again at once: nothing to do.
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
    fn a_log_with_nowhere_to_keep_its_end_is_still_emptied_and_only_a_few_are_kept() {
        let (root, id, path) = docker_log("full", MIN_LIMIT + 5);
        // A file where the folder would be: nothing can be written there.
        let keep = root.join("kept");
        std::fs::write(&keep, b"x").unwrap();
        let done = cut(&path, &id, MIN_LIMIT, &keep, 5).unwrap().unwrap();
        assert!(!done.kept && done.freed == MIN_LIMIT + 5);
        std::fs::remove_file(&keep).unwrap();
        std::fs::create_dir(&keep).unwrap();
        std::fs::write(keep.join("another-1.log"), b"x").unwrap();
        for now in 10..16 {
            empty(&path, &id, &keep, now).unwrap();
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
        #[cfg(unix)]
        {
            std::fs::create_dir(root.join(&gone)).unwrap();
            std::os::unix::fs::symlink(&elsewhere, &away).unwrap();
            assert!(try_it(&away, &gone).is_err(), "a link");
        }
        for file in [&path, &elsewhere] {
            assert_eq!(std::fs::metadata(file).unwrap().len(), MIN_LIMIT + 5);
        }
        assert!(!keep.exists());
        std::fs::remove_dir_all(&root).unwrap();
    }
}
