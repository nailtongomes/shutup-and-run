//! What Windows and its programs leave behind (0.3.14): a Windows server's
//! cleanup also removes the leftovers of the logged-on user's temporary
//! folders that nothing changed for [`KEEP_DAYS`] days and nothing has open.
//!
//! The folders are fixed here ([`Places::of_this_user`]): no request, key or
//! page names one. Each entry of them goes whole or stays whole. A folder
//! with anything newer inside stays, and so does one in use: it is renamed
//! first, which Windows refuses while anything in it is open, so a program
//! that has run for days never loses half of its files. Links and junctions
//! are never followed, and never removed as an entry.
//!
//! The downloads pip and npm keep (1.0.0) go file by file after
//! [`CACHE_DAYS`]: each stands alone, and both fetch again what is missing.

use std::path::{Path, PathBuf};
use std::time::{Duration, SystemTime};

/// An entry stays until nothing in it changed for this long.
pub const KEEP_DAYS: u64 = 3;
/// A file of a cache of downloads stays for this long.
pub const CACHE_DAYS: u64 = 30;
/// What pywin32 writes for Excel and the like: small, shared by the robots,
/// and made while they run, so one that goes may break another's start.
const SHARED: &str = "gen_py";

/// The name an entry gets once it was found unused. One left by a pass that
/// was cut short is removed by the next, whatever its age.
const TRASH: &str = "shutup-and-run-trash-";

/// What a pass over the temporary folders did.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct Swept {
    pub status: &'static str,
    /// Entries of the folders that went, a folder with all in it as one.
    pub removed: u64,
    pub freed_bytes: u64,
    /// Old enough to go, and open in some program (or not this user's).
    pub in_use: u64,
}

/// Where to look, and what must never go even from there.
#[derive(Debug, Clone, Default)]
pub struct Places {
    roots: Vec<PathBuf>,
    caches: Vec<PathBuf>,
    keep: Vec<PathBuf>,
}

impl Places {
    /// The temporary folders of the user the server runs as.
    pub fn of_this_user(keep: &[&Path]) -> Self {
        let local = std::env::var_os("LOCALAPPDATA")
            .map(PathBuf::from)
            .filter(|dir| cfg!(windows) && dir.is_absolute());
        let Some(local) = local else {
            return Self::default();
        };
        let reports = local.join("Microsoft").join("Windows").join("WER");
        Self::new(
            vec![
                local.join("Temp"),
                local.join("CrashDumps"),
                reports.join("ReportArchive"),
                reports.join("ReportQueue"),
            ],
            keep,
        )
        .with_caches(vec![
            local.join("pip").join("Cache"),
            // Not `_npx` beside them: programs installed to run from there.
            local.join("npm-cache").join("_cacache"),
            local.join("npm-cache").join("_logs"),
        ])
    }

    fn with_caches(mut self, caches: Vec<PathBuf>) -> Self {
        self.caches = caches;
        self
    }

    pub(crate) fn new(roots: Vec<PathBuf>, keep: &[&Path]) -> Self {
        // As the disk names them: %TEMP% often comes in its short form.
        let real = |p: &Path| p.canonicalize().unwrap_or_else(|_| p.to_path_buf());
        Self {
            roots,
            caches: Vec::new(),
            keep: keep.iter().map(|p| real(p)).collect(),
        }
    }

    pub fn is_empty(&self) -> bool {
        self.roots.is_empty()
    }

    /// One pass. Whatever cannot be read, renamed or removed stays.
    pub fn sweep(&self, now: SystemTime) -> Swept {
        let mut swept = Swept::default();
        let Some(before) = now.checked_sub(Duration::from_secs(KEEP_DAYS * 86_400)) else {
            return swept;
        };
        for root in &self.roots {
            self.sweep_folder(root, before, true, &mut swept);
        }
        if let Some(before) = now.checked_sub(Duration::from_secs(CACHE_DAYS * 86_400)) {
            for cache in &self.caches {
                self.sweep_files(cache, before, &mut swept);
            }
        }
        swept
    }

    /// The files under `dir` older than `before`, one by one. The folders
    /// stay.
    fn sweep_files(&self, dir: &Path, before: SystemTime, swept: &mut Swept) {
        if std::fs::symlink_metadata(dir).map_or(true, |m| is_link(&m) || !m.is_dir()) {
            return;
        }
        for entry in std::fs::read_dir(dir).into_iter().flatten().flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if is_link(&meta) || self.kept(&path) {
                continue;
            }
            if meta.is_dir() {
                self.sweep_files(&path, before, swept);
            } else if matches!(look(&path, &meta, before), Look::Unused) {
                discard(&path, &meta, swept);
            }
        }
    }

    fn sweep_folder(&self, dir: &Path, before: SystemTime, sessions: bool, swept: &mut Swept) {
        // A folder moved elsewhere through a junction is not ours to judge.
        if std::fs::symlink_metadata(dir).map_or(true, |m| is_link(&m) || !m.is_dir()) {
            return;
        }
        let Ok(entries) = std::fs::read_dir(dir) else {
            return;
        };
        for entry in entries.flatten() {
            let path = entry.path();
            let Ok(meta) = std::fs::symlink_metadata(&path) else {
                continue;
            };
            if is_link(&meta) || self.kept(&path) {
                continue;
            }
            let name = entry.file_name().to_string_lossy().into_owned();
            if name.eq_ignore_ascii_case(SHARED) {
                continue;
            }
            // Temp\1, Temp\2: the Temp of each Remote Desktop session.
            if sessions
                && meta.is_dir()
                && name.len() <= 3
                && name.bytes().all(|b| b.is_ascii_digit())
            {
                self.sweep_folder(&path, before, false, swept);
                continue;
            }
            if name.starts_with(TRASH) {
                discard(&path, &meta, swept);
                continue;
            }
            match look(&path, &meta, before) {
                Look::Recent => {}
                Look::InUse => swept.in_use += 1,
                Look::Unused if meta.is_dir() => {
                    let trash = dir.join(format!("{TRASH}{}", crate::launcher::random_id()));
                    match rename_unused(&path, &trash) {
                        Ok(()) => discard(&trash, &meta, swept),
                        Err(_) => swept.in_use += 1,
                    }
                }
                Look::Unused => discard(&path, &meta, swept),
            }
        }
    }

    fn kept(&self, path: &Path) -> bool {
        if self.keep.is_empty() {
            return false;
        }
        match path.canonicalize() {
            Ok(real) => self.keep.iter().any(|k| k.starts_with(&real)),
            Err(_) => true,
        }
    }
}

enum Look {
    Recent,
    InUse,
    Unused,
}

/// The newest change anywhere under an entry decides. A file unpacked today
/// keeps the date it had in its package, so the day it was made counts too.
fn look(path: &Path, meta: &std::fs::Metadata, before: SystemTime) -> Look {
    let recent = |m: &std::fs::Metadata| {
        m.modified().map_or(true, |at| at >= before) || m.created().is_ok_and(|at| at >= before)
    };
    if recent(meta) {
        return Look::Recent;
    }
    if is_link(meta) {
        return Look::Unused;
    }
    if !meta.is_dir() {
        return match loaded(path) {
            true => Look::InUse,
            false => Look::Unused,
        };
    }
    let Ok(entries) = std::fs::read_dir(path) else {
        return Look::InUse;
    };
    let mut found = Look::Unused;
    for entry in entries {
        let Ok(entry) = entry else {
            return Look::InUse;
        };
        let path = entry.path();
        let Ok(meta) = std::fs::symlink_metadata(&path) else {
            return Look::InUse;
        };
        match look(&path, &meta, before) {
            Look::Recent => return Look::Recent,
            Look::InUse => found = Look::InUse,
            Look::Unused => {}
        }
    }
    found
}

/// Removes an entry and counts it, or what of it went.
fn discard(path: &Path, meta: &std::fs::Metadata, swept: &mut Swept) {
    let before = size(path);
    let gone = match meta.is_dir() {
        true => std::fs::remove_dir_all(path),
        false => std::fs::remove_file(path),
    };
    match gone {
        Ok(()) => {
            swept.removed += 1;
            swept.freed_bytes += before;
        }
        Err(_) => {
            swept.in_use += 1;
            swept.freed_bytes += before.saturating_sub(size(path));
        }
    }
}

/// The bytes under a path, links not followed.
fn size(path: &Path) -> u64 {
    let Ok(meta) = std::fs::symlink_metadata(path) else {
        return 0;
    };
    if is_link(&meta) {
        return 0;
    }
    if !meta.is_dir() {
        return meta.len();
    }
    std::fs::read_dir(path).map_or(0, |entries| {
        entries.flatten().map(|entry| size(&entry.path())).sum()
    })
}

/// A link, a junction, or any other reparse point (a file kept online).
#[cfg(windows)]
pub(crate) fn is_link(meta: &std::fs::Metadata) -> bool {
    use std::os::windows::fs::MetadataExt;
    const FILE_ATTRIBUTE_REPARSE_POINT: u32 = 0x400;
    meta.file_attributes() & FILE_ATTRIBUTE_REPARSE_POINT != 0
}

#[cfg(not(windows))]
pub(crate) fn is_link(meta: &std::fs::Metadata) -> bool {
    meta.file_type().is_symlink()
}

/// Whether a program may run from this file: Windows gives no handle to
/// write to an .exe or a library that is loaded, and may let its folder be
/// renamed. One that cannot be written for another reason stays too.
#[cfg(windows)]
fn loaded(path: &Path) -> bool {
    path.extension().is_some_and(|e| {
        ["exe", "dll", "pyd"]
            .iter()
            .any(|x| e.eq_ignore_ascii_case(x))
    }) && std::fs::OpenOptions::new().write(true).open(path).is_err()
}

#[cfg(not(windows))]
fn loaded(_path: &Path) -> bool {
    false
}

/// The plain rename, which fails while anything under the folder is open.
/// `std::fs::rename` may fall back to one that does not.
#[cfg(windows)]
fn rename_unused(from: &Path, to: &Path) -> std::io::Result<()> {
    use std::os::windows::ffi::OsStrExt;
    #[link(name = "kernel32")]
    extern "system" {
        fn MoveFileExW(from: *const u16, to: *const u16, flags: u32) -> i32;
    }
    let wide = |p: &Path| -> Vec<u16> { p.as_os_str().encode_wide().chain([0]).collect() };
    // SAFETY: both are NUL-terminated and live through the call.
    match unsafe { MoveFileExW(wide(from).as_ptr(), wide(to).as_ptr(), 0) } {
        0 => Err(std::io::Error::last_os_error()),
        _ => Ok(()),
    }
}

#[cfg(not(windows))]
fn rename_unused(from: &Path, to: &Path) -> std::io::Result<()> {
    std::fs::rename(from, to)
}

#[cfg(test)]
mod tests {
    use super::*;
    use std::fs;

    const DAY: u64 = 86_400;

    fn folder(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!(
            "shutup-and-run-temp-{tag}-{}",
            crate::launcher::random_id()
        ));
        fs::create_dir_all(&dir).unwrap();
        dir
    }

    fn write(path: &Path, bytes: usize) {
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(path, vec![b'x'; bytes]).unwrap();
    }

    /// The files of a test are made now, so the pass runs days later.
    fn in_days(days: u64) -> SystemTime {
        SystemTime::now() + Duration::from_secs(days * DAY)
    }

    fn touched(path: &Path, at: SystemTime) {
        fs::OpenOptions::new()
            .write(true)
            .open(path)
            .unwrap()
            .set_modified(at)
            .unwrap();
    }

    #[test]
    fn what_nothing_changed_for_days_goes_whole_and_what_is_newer_stays_whole() {
        let root = folder("age");
        write(&root.join("old.tmp"), 10);
        write(&root.join("scoped_dir1/Default/Cache/data"), 100);
        write(&root.join("scoped_dir1/lock"), 5);
        write(&root.join("robot/state/new.txt"), 7);
        write(&root.join("robot/old.txt"), 7);
        fs::create_dir(root.join("empty")).unwrap();
        touched(&root.join("robot/state/new.txt"), in_days(3));
        let places = Places::new(vec![root.clone(), root.join("absent")], &[]);

        // Made today: nothing goes, whatever date a file says it has.
        touched(
            &root.join("old.tmp"),
            SystemTime::now() - Duration::from_secs(90 * DAY),
        );
        #[cfg(windows)]
        assert_eq!(places.sweep(SystemTime::now()), Swept::default());

        assert_eq!(
            places.sweep(in_days(4)),
            Swept {
                status: "",
                removed: 3,
                freed_bytes: 115,
                in_use: 0
            }
        );
        let left: Vec<_> = fs::read_dir(&root)
            .unwrap()
            .map(|e| e.unwrap().file_name())
            .collect();
        assert_eq!(left, ["robot"]);
        assert!(root.join("robot/old.txt").exists(), "a folder stays whole");
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_session_folder_is_looked_into_and_what_was_cut_short_is_finished() {
        let root = folder("session");
        write(&root.join("2/old/a"), 1);
        write(&root.join("2/new"), 1);
        touched(&root.join("2/new"), in_days(4));
        write(&root.join(format!("{TRASH}x/a")), 1);
        touched(&root.join(format!("{TRASH}x/a")), in_days(4));
        // Only one level: a program's own folder may be a number too.
        write(&root.join("2/7/a"), 1);
        let swept = Places::new(vec![root.clone()], &[]).sweep(in_days(4));
        assert_eq!((swept.removed, swept.in_use), (3, 0), "{swept:?}");
        assert!(root.join("2/new").exists());
        assert!(!root.join("2/old").exists() && !root.join("2/7").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn what_the_server_needs_stays_whatever_its_age() {
        let root = folder("keep");
        write(&root.join("server/history.db"), 1);
        write(&root.join("other/file"), 1);
        let keep = root.join("server/history.db");
        let swept = Places::new(vec![root.clone()], &[&keep]).sweep(in_days(9));
        assert_eq!(swept.removed, 1);
        assert!(keep.exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_cache_goes_file_by_file_after_30_days_and_what_robots_share_stays() {
        let root = folder("cache");
        let (temp, cache) = (root.join("Temp"), root.join("pip/Cache"));
        write(&temp.join("gen_py/3.12/excel.py"), 4);
        write(&temp.join("2/GEN_PY/a.py"), 4);
        write(&temp.join("old/a"), 1);
        write(&cache.join("http-v2/a/b/old"), 10);
        write(&cache.join("http-v2/a/b/new"), 20);
        touched(&cache.join("http-v2/a/b/new"), in_days(20));
        let places = Places::new(vec![temp.clone()], &[]).with_caches(vec![cache.clone()]);
        // A week later the temporary folder goes, the downloads stay.
        assert_eq!(places.sweep(in_days(7)).removed, 1);
        let swept = places.sweep(in_days(31));
        assert_eq!((swept.removed, swept.freed_bytes), (1, 10), "{swept:?}");
        assert!(cache.join("http-v2/a/b/new").exists());
        assert!(temp.join("gen_py/3.12/excel.py").exists());
        assert!(temp.join("2/GEN_PY/a.py").exists());
        fs::remove_dir_all(&root).unwrap();
    }

    #[test]
    fn a_link_is_never_followed_nor_taken() {
        let root = folder("link");
        let outside = folder("outside");
        write(&outside.join("precious"), 3);
        let link = |at: &Path| {
            #[cfg(unix)]
            std::os::unix::fs::symlink(&outside, at).unwrap();
            // A junction needs no privilege; a symbolic link does.
            #[cfg(windows)]
            assert!(std::process::Command::new("cmd")
                .args(["/C", "mklink", "/J"])
                .arg(at)
                .arg(&outside)
                .status()
                .unwrap()
                .success());
        };
        link(&root.join("elsewhere"));
        write(&root.join("old/a"), 1);
        // `mklink` reads a slash as an option.
        link(&root.join("old").join("inside"));
        let swept = Places::new(vec![root.clone()], &[]).sweep(in_days(4));
        assert_eq!((swept.removed, swept.freed_bytes), (1, 1), "{swept:?}");
        assert!(root.join("elsewhere").exists());
        assert!(outside.join("precious").exists());
        // A temporary folder that is itself a link is left alone.
        assert_eq!(
            Places::new(vec![root.join("elsewhere")], &[]).sweep(in_days(4)),
            Swept::default()
        );
        assert!(outside.join("precious").exists());
        fs::remove_dir_all(&root).unwrap();
        fs::remove_dir_all(&outside).unwrap();
    }

    #[test]
    fn only_windows_has_these_folders() {
        assert_eq!(Places::of_this_user(&[]).is_empty(), !cfg!(windows));
    }

    /// Every way a program holds its folder: the folder stays whole.
    #[cfg(windows)]
    #[test]
    fn a_folder_in_use_stays_whole() {
        use std::os::windows::fs::OpenOptionsExt;
        let root = folder("use");
        let places = Places::new(vec![root.clone()], &[]);
        let make = |name: &str| {
            write(&root.join(name).join("data/a.txt"), 1);
            write(&root.join(name).join("b.txt"), 1);
            root.join(name)
        };

        // An open file, one opened so that others may delete it, a program
        // started from the folder, and a program whose folder it is.
        let plain = make("plain");
        let held = fs::File::open(plain.join("data/a.txt")).unwrap();
        let shared = make("shared");
        let also = fs::OpenOptions::new()
            .read(true)
            .share_mode(7)
            .open(shared.join("data/a.txt"))
            .unwrap();
        let system = PathBuf::from(std::env::var_os("SystemRoot").unwrap()).join("System32");
        let runs = make("runs");
        let exe = runs.join("data/pinger.exe");
        fs::copy(system.join("PING.EXE"), &exe).unwrap();
        let start = |program: &Path, dir: &Path| {
            std::process::Command::new(program)
                .args(["-n", "60", "127.0.0.1"])
                .current_dir(dir)
                .stdout(std::process::Stdio::null())
                .spawn()
                .unwrap()
        };
        let mut from = start(&exe, &system);
        let inside = make("inside");
        let mut within = start(&system.join("PING.EXE"), &inside.join("data"));
        write(&root.join("free/a"), 1);
        let single = root.join("single.log");
        write(&single, 1);
        let log = fs::OpenOptions::new()
            .read(true)
            .share_mode(3)
            .open(&single)
            .unwrap();
        std::thread::sleep(Duration::from_secs(1));

        let swept = places.sweep(in_days(4));
        let whole: Vec<_> = [&plain, &shared, &runs, &inside]
            .map(|dir| dir.join("data/a.txt").exists() && dir.join("b.txt").exists())
            .into();
        let (stayed, alive) = (single.exists(), from.try_wait().unwrap().is_none());
        drop((held, also, log));
        for child in [&mut from, &mut within] {
            child.kill().unwrap();
            child.wait().unwrap();
        }
        assert_eq!(whole, [true; 4], "{swept:?}");
        assert!(stayed && alive);
        assert_eq!((swept.removed, swept.in_use), (1, 5), "{swept:?}");

        // Nothing holds them any more; a read-only file is no obstacle.
        let mut read_only = fs::metadata(plain.join("b.txt")).unwrap().permissions();
        read_only.set_readonly(true);
        fs::set_permissions(plain.join("b.txt"), read_only).unwrap();
        std::thread::sleep(Duration::from_secs(1));
        let swept = places.sweep(in_days(4));
        assert_eq!((swept.removed, swept.in_use), (5, 0), "{swept:?}");
        assert_eq!(fs::read_dir(&root).unwrap().count(), 0);
        fs::remove_dir_all(&root).unwrap();
    }
}
