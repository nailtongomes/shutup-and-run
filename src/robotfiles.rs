//! A folder of its own for each robot, that outlives its container (1.1.0,
//! asked for by the owner): checkpoints, what it knew at the last run, the
//! files it made. And one folder of the server's, read-only to all of them.
//!
//! Every server has it, with the least room (1.3.0), and the panel turns it
//! on or off and sets how much and for how long ([`Set`]); where the folders
//! are is the machine's alone. A request only says `"files": true` and never
//! names a path. The robot is `COMPUTERNAME` of the
//! request's env. Its folder is `ROBOT_FILES_DIR/robots/NAME`, at `/files` in
//! its container, and `ROBOT_FILES_DIR/shared` is at `/shared`, read-only. A
//! Windows server mounts nothing: the script gets the two paths. On both the
//! script reads them from [`ENV_FILES`] and [`ENV_SHARED`], which are not
//! there for a job that did not ask.
//!
//! What is in a robot's folder was put there by a container that may run as
//! root: a link to `/etc/shadow`, a pipe, a device. Nothing here follows a
//! link or opens what is not a plain file ([`Dir`]).

mod deleted;
mod sent;

use crate::launcher::{LaunchError, Launcher};
use crate::runtime::StartSpec;
use axum::body::Body;
use axum::extract::{Query, Request, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use futures_util::StreamExt;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::collections::{BTreeMap, HashMap};
use std::ffi::{OsStr, OsString};
use std::fs::{File, Metadata};
use std::io::Write;
use std::path::{Path, PathBuf};
use std::sync::{Arc, Mutex};
use std::time::{Duration, SystemTime, UNIX_EPOCH};

pub const MOUNT: &str = "/files";
pub const SHARED_MOUNT: &str = "/shared";
pub const ENV_FILES: &str = "SHUR_FILES_DIR";
pub const ENV_SHARED: &str = "SHUR_SHARED_DIR";
/// The folder of a robot's that the cleanup never looks into.
pub const KEEP: &str = "keep";

#[cfg(not(windows))]
pub const DEFAULT_DIR: &str = "/srv/shur-storage";
#[cfg(windows)]
pub const DEFAULT_DIR: &str = "C:\\Users\\Public\\shur-storage";
pub const DEFAULT_PERCENT: u8 = 20;
pub const DEFAULT_DAYS: u64 = 60;
pub const MAX_DAYS: u64 = 3650;
/// The least the robots of a server may keep, together.
pub const MIN_LIMIT: u64 = 512 * 1024 * 1024;
/// The largest file sent to a folder. A robot writes what it wants.
pub const MAX_UPLOAD: u64 = 100 * 1024 * 1024;
/// The entries of one folder a listing gives.
const LIST_MAX: usize = 1000;
const MAX_PARTS: usize = 32;

pub const OFF: &str = "FILES_OFF";
pub const IN_USE: &str = "FILES_IN_USE";
pub const FULL: &str = "FILES_FULL";
pub const NOT_FOUND: &str = "FILES_NOT_FOUND";
pub const BAD_NAME: &str = "FILES_BAD_NAME";
pub const TOO_LARGE: &str = "FILES_TOO_LARGE";
pub const NOT_DONE: &str = "FILES_NOT_DONE";
pub const FOLDER: &str = "FILES_FOLDER_UNUSABLE";
pub const BAD_SET: &str = "FILES_SETTING_INVALID";
pub const THERE: &str = "FILES_THERE";
pub const NOT_ZIPPED: &str = "FILES_NOT_ZIPPED";
pub const CODES: [&str; 11] = [
    OFF, IN_USE, FULL, NOT_FOUND, BAD_NAME, TOO_LARGE, NOT_DONE, FOLDER, BAD_SET, THERE, NOT_ZIPPED,
];

/// Why a job with `files` does not start.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Refusal {
    /// `robot_files` is not on here.
    Off,
    /// The robot already runs with its folder: two would write over one
    /// another's checkpoint.
    InUse { robot: String, job: String },
    /// The robots keep more than their limit. A person frees it.
    Full { used: u64, limit: u64 },
}

impl Refusal {
    pub fn code(&self) -> &'static str {
        match self {
            Refusal::Off => OFF,
            Refusal::InUse { .. } => IN_USE,
            Refusal::Full { .. } => FULL,
        }
    }
}

impl std::fmt::Display for Refusal {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        use crate::resources::human;
        match self {
            Refusal::Off => write!(f, "robots' files is off on this server"),
            Refusal::InUse { robot, .. } => {
                write!(f, "{robot} is running with its folder of files")
            }
            Refusal::Full { used, limit } => write!(
                f,
                "the robots' files take {}, and the limit is {}",
                human(*used),
                human(*limit)
            ),
        }
    }
}

/// `robot_files_max`: a part of what the disk could give them, or a size.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Share {
    Percent(u8),
    Bytes(u64),
}

impl Share {
    pub fn parse(text: &str) -> Result<Self, String> {
        let text = text.trim();
        if let Some(percent) = text.strip_suffix('%') {
            return match percent.trim().parse::<u8>() {
                Ok(percent @ 1..=90) => Ok(Share::Percent(percent)),
                _ => {
                    Err("robot_files_max is 1% to 90% of the disk's room, or a size as 100g".into())
                }
            };
        }
        match crate::config::parse_size("robot_files_max", text).map_err(|err| err.0)? {
            bytes if bytes < MIN_LIMIT => Err("robot_files_max is at least 512m".into()),
            bytes => Ok(Share::Bytes(bytes)),
        }
    }
}

/// As `robot_files_max` takes it: `20%`, `512m`, `100g`.
impl std::fmt::Display for Share {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            Share::Percent(percent) => write!(f, "{percent}%"),
            Share::Bytes(bytes) if bytes % (1 << 30) == 0 => write!(f, "{}g", bytes >> 30),
            Share::Bytes(bytes) if bytes % (1 << 20) == 0 => write!(f, "{}m", bytes >> 20),
            Share::Bytes(bytes) => write!(f, "{bytes}"),
        }
    }
}

/// What the machine's config says of it, on or off.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Config {
    pub on: bool,
    pub storage: Storage,
}

impl Config {
    pub fn in_force(&self) -> Option<Storage> {
        self.on.then(|| self.storage.clone())
    }
}

/// What the panel may set (1.3.0, asked for by the owner: no one enters each
/// server for it). Never where the folders are.
#[derive(Debug, Clone, PartialEq, Eq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Set {
    pub on: bool,
    pub max: String,
    pub days: u64,
}

impl Set {
    fn of(on: bool, storage: &Storage) -> Self {
        Self {
            on,
            max: storage.max.to_string(),
            days: storage.days,
        }
    }
}

/// The panel's, with what the config said then: a later change at the machine
/// is the last word, as with the capacity.
#[derive(Serialize, Deserialize)]
struct Kept {
    set: Set,
    base: Set,
}

const KEPT: &str = "robot_files_set";

/// The config with what the panel set on top.
pub fn overlay(settings: &mut crate::config::Settings, store: &crate::store::Store) {
    let Some(config) = settings.robot_files_config.clone() else {
        return;
    };
    let kept = store.meta(KEPT).ok().flatten();
    let Some(kept) = kept.and_then(|text| serde_json::from_str::<Kept>(&text).ok()) else {
        return;
    };
    let Ok(max) = Share::parse(&kept.set.max) else {
        return;
    };
    if kept.base != Set::of(config.on, &config.storage) {
        return;
    }
    settings.robot_files = kept.set.on.then_some(Storage {
        max,
        days: kept.set.days,
        ..config.storage
    });
}

/// The machine's settings of this, there only when it is on.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Storage {
    pub dir: PathBuf,
    pub max: Share,
    /// A file nothing wrote or read for this many days goes; 0 never.
    pub days: u64,
}

impl Storage {
    fn robots(&self) -> PathBuf {
        self.dir.join("robots")
    }
    fn shared(&self) -> PathBuf {
        self.dir.join("shared")
    }
    /// What was deleted for good waits here, out of everyone's sight, for the
    /// seconds or minutes its blocks take to go.
    pub(crate) fn trash(&self) -> PathBuf {
        self.dir.join("trash")
    }

    /// Makes the folders. Only the service enters `robots`: in there each
    /// robot's folder is open to whatever user its container runs as.
    pub fn ready(&self) -> std::io::Result<()> {
        for (dir, mode) in [
            (self.robots(), 0o700),
            (self.shared(), 0o755),
            (self.trash(), 0o700),
        ] {
            std::fs::create_dir_all(&dir)?;
            Dir::open(&dir)?.mode(mode)?;
        }
        Ok(())
    }

    /// The most the robots may keep: the part of what is free and what they
    /// have already, so that it does not shrink as they write.
    pub fn limit(&self, used: u64) -> u64 {
        match self.max {
            Share::Bytes(bytes) => bytes,
            Share::Percent(percent) => {
                let free = self.disk_free().unwrap_or(0);
                ((free.saturating_add(used) as u128 * percent as u128 / 100) as u64).max(MIN_LIMIT)
            }
        }
    }

    fn disk_free(&self) -> Option<u64> {
        let there = self.dir.ancestors().find(|dir| dir.exists())?;
        crate::resources::disk_free(there)
    }

    /// Makes the robot's folder and points the job at it and at the shared
    /// one.
    pub fn stage(&self, robot: &str, windows: bool, spec: &mut StartSpec) -> std::io::Result<()> {
        self.ready()?;
        let own = self.robots().join(robot);
        Dir::open(&self.robots())?.make(robot, 0o777)?;
        let (files, shared) = if windows {
            (
                own.display().to_string(),
                self.shared().display().to_string(),
            )
        } else {
            spec.binds.push(format!("{}:{MOUNT}", own.display()));
            spec.binds
                .push(format!("{}:{SHARED_MOUNT}:ro", self.shared().display()));
            (MOUNT.to_string(), SHARED_MOUNT.to_string())
        };
        // A request that names these two would mislead its own script.
        spec.env.retain(|pair| {
            let name = pair.split_once('=').map_or(pair.as_str(), |(name, _)| name);
            !name.eq_ignore_ascii_case(ENV_FILES) && !name.eq_ignore_ascii_case(ENV_SHARED)
        });
        spec.env.push(format!("{ENV_FILES}={files}"));
        spec.env.push(format!("{ENV_SHARED}={shared}"));
        Ok(())
    }

    /// Removes what a send that was cut left.
    fn clean_cut(&self) {
        let mut gone = 0;
        for top in [self.robots(), self.shared()] {
            let Ok(top) = Dir::open(&top) else { continue };
            top.walk(&mut |dir, _, name, meta| {
                if !meta.is_dir() && cut_short(name) {
                    gone += usize::from(std::fs::remove_file(dir.at().join(name)).is_ok());
                }
                true
            });
        }
        if gone > 0 {
            tracing::info!(files = gone, "files that did not arrive whole were removed");
        }
    }

    /// Deletes what no one wrote or read for `days`, but in [`KEEP`], of the
    /// robots `rests` says do not run now. How many files, and their bytes.
    pub fn clean_old(&self, now: SystemTime, rests: impl Fn(&str) -> bool) -> Size {
        let mut gone = Size::default();
        let Some(limit) = now
            .checked_sub(Duration::from_secs(self.days * 86_400))
            .filter(|_| self.days > 0)
        else {
            return gone;
        };
        let Ok(robots) = Dir::open(&self.robots()) else {
            return gone;
        };
        for robot in robots.texts().unwrap_or_default() {
            if !rests(&robot) {
                continue;
            }
            let Ok(top) = robots.sub(&robot) else {
                continue;
            };
            top.walk(&mut |dir, depth, name, meta| {
                if depth == 0 && name == KEEP {
                    return false;
                }
                if !meta.is_dir() && last_touch(meta).is_some_and(|at| at < limit) {
                    let bytes = on_disk(meta);
                    if std::fs::remove_file(dir.at().join(name)).is_ok() {
                        gone.files += 1;
                        gone.bytes += bytes;
                    }
                }
                true
            });
        }
        gone
    }
}

/// The folder's name for a request: `COMPUTERNAME`, as it is. Never cleaned
/// into another: two robots would then share one folder.
pub fn robot_of(env: &HashMap<String, String>) -> Result<String, String> {
    let name = env
        .get(crate::launcher::LABEL_ENV)
        .map(|name| name.trim())
        .unwrap_or_default();
    if name.is_empty() {
        return Err("files needs COMPUTERNAME in env: it names the robot's folder".into());
    }
    match robot_name(name) {
        true => Ok(name.to_string()),
        false => Err(
            "files: COMPUTERNAME names the robot's folder: 1-64 letters, digits, spaces and ._-#()@+, not starting or ending with a dot"
                .into(),
        ),
    }
}

/// One plain folder name on both systems. No `:`, which ends a path in a
/// container's mount.
fn robot_name(name: &str) -> bool {
    name.chars().count() <= 64
        && crate::outputs::plain(name)
        && name
            .chars()
            .all(|c| c.is_alphanumeric() || " ._-#()@+".contains(c))
}

/// Two names of one folder: Windows does not tell the case apart.
pub fn same_robot(a: &str, b: &str) -> bool {
    a == b || (cfg!(windows) && a.to_lowercase() == b.to_lowercase())
}

/// Files and what they take of the disk.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, Serialize, Deserialize)]
pub struct Size {
    pub files: u64,
    pub bytes: u64,
}

/// What was measured last, for the admission of a job, `/health` and the page:
/// a folder of a hundred thousand files is not walked for a question.
#[derive(Default)]
pub struct Book {
    robots: Mutex<Option<BTreeMap<String, Size>>>,
    shared: Mutex<Size>,
    /// The files to share ([`sent`]).
    sent: Mutex<Size>,
    /// Whether the disk keeps when a file was read; None before a look.
    reads: Mutex<Option<bool>>,
    /// Held while something deleted is counted: Windows moves no folder that
    /// has something open in it. Taken before the slot lock, never inside.
    counting: tokio::sync::Mutex<()>,
}

impl Book {
    /// All the robots' together; None before the first look.
    pub fn used(&self) -> Option<u64> {
        let robots = self.robots.lock().expect("files");
        robots
            .as_ref()
            .map(|robots| robots.values().map(|size| size.bytes).sum())
    }
    fn of(&self, robot: &str) -> Option<Size> {
        let robots = self.robots.lock().expect("files");
        robots
            .as_ref()
            .and_then(|robots| robots.get(robot).copied())
    }
    /// The robot that keeps the most, for a notice (1.8.0): one alone may
    /// stop all the others.
    fn largest(&self) -> Option<(String, u64)> {
        let robots = self.robots.lock().expect("files");
        let sizes = robots.iter().flatten();
        sizes
            .map(|(name, size)| (name.clone(), size.bytes))
            .max_by_key(|(_, bytes)| *bytes)
    }
    fn set_sent(&self, size: Size) {
        *self.sent.lock().expect("files") = size;
    }
    fn count(&self) -> usize {
        let robots = self.robots.lock().expect("files");
        robots.as_ref().map_or(0, BTreeMap::len)
    }

    /// Looks at everything again. Takes as long as there are files: apart.
    pub fn measure_all(&self, storage: &Storage) {
        let mut found = BTreeMap::new();
        if let Ok(robots) = Dir::open(&storage.robots()) {
            for name in robots.texts().unwrap_or_default() {
                if let Ok(dir) = robots.sub(&name) {
                    found.insert(name, dir.size());
                }
            }
        }
        *self.robots.lock().expect("files") = Some(found);
        self.measure_shared(storage);
    }
    fn measure_shared(&self, storage: &Storage) {
        let size = Dir::open(&storage.shared()).map(|dir| dir.size());
        *self.shared.lock().expect("files") = size.unwrap_or_default();
    }
    /// One robot's folder, or that it is gone.
    pub fn measure(&self, storage: &Storage, robot: &str) {
        let size = Dir::open(&storage.robots())
            .and_then(|robots| robots.sub(robot))
            .map(|dir| dir.size());
        let mut robots = self.robots.lock().expect("files");
        // Before the first look there is nothing to correct.
        if let Some(robots) = robots.as_mut() {
            match size {
                Ok(size) => robots.insert(robot.to_string(), size),
                Err(_) => robots.remove(robot),
            };
        }
    }
}

/// An open folder, reached with no link on the way. On Linux what is under
/// it is named through the open folder itself (`/proc/self/fd`), so a robot
/// that swaps a folder for a link in between leads nowhere. On Windows a
/// script already reads whatever this service does.
pub(crate) struct Dir {
    #[cfg(unix)]
    file: File,
    #[cfg(not(unix))]
    path: PathBuf,
}

#[cfg(unix)]
impl Dir {
    pub(crate) fn open(path: &Path) -> std::io::Result<Self> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
            .open(path)?;
        Ok(Self { file })
    }
    pub(crate) fn at(&self) -> PathBuf {
        use std::os::fd::AsRawFd;
        PathBuf::from(format!("/proc/self/fd/{}", self.file.as_raw_fd()))
    }
    pub(crate) fn mode(&self, mode: u32) -> std::io::Result<()> {
        use std::os::unix::fs::PermissionsExt;
        self.file
            .set_permissions(std::fs::Permissions::from_mode(mode))
    }
    /// A plain file of it. One that is a pipe does not hold the open.
    pub(crate) fn file(&self, name: &str) -> std::io::Result<File> {
        use std::os::unix::fs::OpenOptionsExt;
        let file = File::options()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
            .open(self.at().join(name))?;
        match file.metadata()?.is_file() {
            true => Ok(file),
            false => Err(std::io::ErrorKind::NotFound.into()),
        }
    }
}

#[cfg(not(unix))]
impl Dir {
    pub(crate) fn open(path: &Path) -> std::io::Result<Self> {
        let meta = std::fs::symlink_metadata(path)?;
        match meta.is_dir() && !crate::temp::is_link(&meta) {
            true => Ok(Self {
                path: path.to_path_buf(),
            }),
            false => Err(std::io::ErrorKind::NotFound.into()),
        }
    }
    pub(crate) fn at(&self) -> PathBuf {
        self.path.clone()
    }
    pub(crate) fn mode(&self, _mode: u32) -> std::io::Result<()> {
        Ok(())
    }
    pub(crate) fn file(&self, name: &str) -> std::io::Result<File> {
        let path = self.path.join(name);
        let meta = std::fs::symlink_metadata(&path)?;
        match meta.is_file() && !crate::temp::is_link(&meta) {
            true => File::open(path),
            false => Err(std::io::ErrorKind::NotFound.into()),
        }
    }
}

impl Dir {
    pub(crate) fn sub(&self, name: impl AsRef<Path>) -> std::io::Result<Self> {
        Self::open(&self.at().join(name))
    }
    fn below(self, parts: &[impl AsRef<Path>]) -> std::io::Result<Self> {
        parts.iter().try_fold(self, |dir, part| dir.sub(part))
    }
    /// The folder `name`, made when it is not there.
    pub(crate) fn make(&self, name: &str, mode: u32) -> std::io::Result<Self> {
        match std::fs::create_dir(self.at().join(name)) {
            Ok(()) => {
                let dir = self.sub(name)?;
                dir.mode(mode)?;
                Ok(dir)
            }
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => self.sub(name),
            Err(err) => Err(err),
        }
    }
    pub(crate) fn names(&self) -> std::io::Result<Vec<OsString>> {
        let entries = std::fs::read_dir(self.at())?;
        Ok(entries.flatten().map(|entry| entry.file_name()).collect())
    }
    /// Those a request can carry.
    pub(crate) fn texts(&self) -> std::io::Result<Vec<String>> {
        let names = self.names()?.into_iter();
        Ok(names.filter_map(|name| name.into_string().ok()).collect())
    }
    /// Every entry below it, with the folder it is in, how deep that is and
    /// its name. `see` says whether to go into a folder. Each folder is
    /// opened from the top again: a deep tree holds no open files.
    pub(crate) fn walk(&self, see: &mut dyn FnMut(&Dir, usize, &OsStr, &Metadata) -> bool) {
        let mut left: Vec<Vec<OsString>> = vec![Vec::new()];
        while let Some(way) = left.pop() {
            let Ok(dir) = self.sub(".").and_then(|top| top.below(&way)) else {
                continue;
            };
            for name in dir.names().unwrap_or_default() {
                let Ok(meta) = std::fs::symlink_metadata(dir.at().join(&name)) else {
                    continue;
                };
                if see(&dir, way.len(), &name, &meta)
                    && meta.is_dir()
                    && !crate::temp::is_link(&meta)
                {
                    let mut way = way.clone();
                    way.push(name);
                    left.push(way);
                }
            }
        }
    }
    pub(crate) fn size(&self) -> Size {
        let mut size = Size::default();
        self.walk(&mut |_, _, _, meta| {
            if !meta.is_dir() {
                size.files += 1;
                size.bytes += on_disk(meta);
            }
            true
        });
        size
    }
}

/// What a file takes of the disk: one with holes takes less than its length.
fn on_disk(meta: &Metadata) -> u64 {
    #[cfg(unix)]
    {
        use std::os::unix::fs::MetadataExt;
        meta.blocks().saturating_mul(512)
    }
    #[cfg(not(unix))]
    meta.len()
}

/// The last time anything wrote, read, made or renamed it. A copy that kept
/// the date of its original is as new as the copy.
fn last_touch(meta: &Metadata) -> Option<SystemTime> {
    #[cfg(unix)]
    let made = {
        use std::os::unix::fs::MetadataExt;
        UNIX_EPOCH.checked_add(Duration::from_secs(meta.ctime().max(0) as u64))
    };
    #[cfg(not(unix))]
    let made = meta.created().ok();
    [meta.modified().ok(), meta.accessed().ok(), made]
        .into_iter()
        .flatten()
        .max()
}

fn unix(at: SystemTime) -> Option<i64> {
    let since = at.duration_since(UNIX_EPOCH).ok()?;
    Some(since.as_secs() as i64)
}

/// Whether the disk of `dir` keeps when a file was read: one mounted with
/// `noatime` does not, nor most Windows servers'. Asked of a file of our own,
/// said to be two days old; one that cannot be asked is a no.
fn keeps_reads(dir: &Path) -> bool {
    let path = dir.join(crate::launcher::random_id());
    let asked = || -> std::io::Result<bool> {
        std::fs::write(&path, "x")?;
        let old = SystemTime::now() - Duration::from_secs(2 * 86_400);
        let times = std::fs::FileTimes::new().set_accessed(old);
        File::options()
            .write(true)
            .open(&path)?
            .set_times(times.set_modified(old))?;
        std::fs::read(&path)?;
        let read = std::fs::metadata(&path)?.accessed()?;
        Ok(read > old + Duration::from_secs(86_400))
    };
    let seen = asked().unwrap_or(false);
    let _ = std::fs::remove_file(&path);
    seen
}

/// A robot that ran within the days of the cleanup may read, at each run, a
/// file it wrote once. Where no read is kept, nothing tells that file from
/// one nobody wants: all of its files stay (1.7.0).
fn may_read(reads: bool, last_run: Option<i64>, now: i64, days: u64) -> bool {
    !reads && last_run.is_some_and(|at| now - at < days as i64 * 86_400)
}

/// The names of the files on their way in start with this, and then with
/// what tells this run of the service from the one before.
const PART: &str = ".upload-";
static THIS_RUN: std::sync::LazyLock<String> = std::sync::LazyLock::new(crate::launcher::random_id);

/// A file that was on its way in when the service was cut: its robot would
/// take it for a whole one, and in the shared folder it would stay for good.
fn cut_short(name: &OsStr) -> bool {
    let Some(rest) = name.to_str().and_then(|name| name.strip_prefix(PART)) else {
        return false;
    };
    let id =
        |text: &str| text.len() == THIS_RUN.len() && text.bytes().all(|b| b.is_ascii_hexdigit());
    match rest.split_once('-') {
        Some((run, one)) => id(run) && id(one) && run != *THIS_RUN,
        // As 1.1.0 to 1.6.0 named them.
        None => id(rest),
    }
}

/// The names of a path below a robot's folder, none of which climbs.
fn parts(path: &str) -> Option<Vec<&str>> {
    let parts: Vec<&str> = path.split('/').collect();
    let good = |part: &&str| match cfg!(windows) {
        true => crate::outputs::plain(part),
        false => {
            !part.is_empty()
                && part.len() <= 255
                && *part != "."
                && *part != ".."
                && !part.contains('\0')
        }
    };
    (path.len() <= 4096 && parts.len() <= MAX_PARTS && parts.iter().all(good)).then_some(parts)
}

// ---------------------------------------------------------------------------
// The API: for the holder of the token.

pub fn api_routes() -> Router<Arc<Launcher>> {
    Router::new()
        .route("/v1/files", get(summary).delete(delete))
        .route("/v1/files/list", get(list))
        .route("/v1/files/file", get(give).put(put))
        .route("/v1/files/settings", get(settings).put(change))
        .route("/v1/files/zip", get(zip))
        .route(
            "/v1/files/deleted/{id}",
            axum::routing::post(deleted::restore).delete(deleted::end),
        )
        .route(
            "/v1/files/sent/{id}",
            get(sent::give)
                .put(sent::put)
                .post(sent::keep)
                .delete(sent::end),
        )
}

struct Failed(StatusCode, &'static str, String);

impl IntoResponse for Failed {
    fn into_response(self) -> Response {
        (self.0, Json(json!({"error": self.2, "code": self.1}))).into_response()
    }
}

fn not_found() -> Failed {
    Failed(StatusCode::NOT_FOUND, NOT_FOUND, "no such file here".into())
}
fn bad_name(why: &str) -> Failed {
    Failed(StatusCode::BAD_REQUEST, BAD_NAME, why.into())
}
fn not_done(err: impl std::fmt::Display) -> Failed {
    Failed(StatusCode::CONFLICT, NOT_DONE, err.to_string())
}
/// The words of the system, with no path in them.
fn io(err: std::io::Error) -> Failed {
    match err.kind() {
        std::io::ErrorKind::NotFound | std::io::ErrorKind::NotADirectory => not_found(),
        _ => not_done(err),
    }
}

/// `robot=NAME`, or `shared=true`; and `path=`, from there.
#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Which {
    robot: Option<String>,
    #[serde(default)]
    shared: bool,
    path: Option<String>,
}

/// The robot whose folder it is; None the shared one.
fn whose(which: &Which) -> Result<Option<String>, Failed> {
    match (&which.robot, which.shared) {
        (Some(robot), false) if robot_name(robot) => Ok(Some(robot.clone())),
        (Some(_), false) => Err(bad_name("robot is not the name of a robot's folder")),
        (None, true) => Ok(None),
        _ => Err(bad_name("say robot=NAME or shared=true")),
    }
}

fn top_of(storage: &Storage, robot: Option<&str>) -> std::io::Result<Dir> {
    match robot {
        Some(robot) => Dir::open(&storage.robots())?.sub(robot),
        None => Dir::open(&storage.shared()),
    }
}

fn storage_of(launcher: &Launcher) -> Result<Storage, Failed> {
    launcher.effective().robot_files.clone().ok_or_else(|| {
        Failed(
            StatusCode::NOT_FOUND,
            OFF,
            "robots' files is off on this server".into(),
        )
    })
}

async fn apart<T: Send + 'static>(
    work: impl FnOnce() -> Result<T, Failed> + Send + 'static,
) -> Result<T, Failed> {
    tokio::task::spawn_blocking(work)
        .await
        .unwrap_or_else(|err| Err(not_done(err)))
}

/// The config of it and what is in force, on or off.
fn settings_now(launcher: &Launcher) -> Result<Value, Failed> {
    let Some(config) = &launcher.settings().robot_files_config else {
        return Err(Failed(
            StatusCode::NOT_FOUND,
            OFF,
            "only a server keeps files of robots".into(),
        ));
    };
    let now = launcher.effective().robot_files.clone();
    // Off, the figures it would have.
    let kept = launcher.store().meta(KEPT).map_err(not_done)?;
    let kept = kept.and_then(|text| serde_json::from_str::<Kept>(&text).ok());
    let base = Set::of(config.on, &config.storage);
    let set = match &now {
        Some(storage) => Set::of(true, storage),
        None => kept
            .filter(|kept| kept.base == base)
            .map_or_else(|| base.clone(), |kept| kept.set),
    };
    let used = launcher.files.used().unwrap_or(0);
    let storage = now.as_ref().unwrap_or(&config.storage);
    Ok(json!({
        "on": now.is_some(),
        "max": set.max,
        "days": set.days,
        "folder": config.storage.dir.display().to_string(),
        "used_bytes": launcher.files.used(),
        "limit_bytes": now.as_ref().map(|storage| storage.limit(used)),
        // The most a size may be: what they have and what is free.
        "room_bytes": storage.disk_free().map(|free| free.saturating_add(used)),
        "config": base,
    }))
}

async fn settings(State(launcher): State<Arc<Launcher>>) -> Result<Json<Value>, Failed> {
    apart(move || settings_now(&launcher).map(Json)).await
}

/// In force at once. A job that runs keeps the folder it has, and what the
/// folders have stays when it is turned off.
async fn change(
    State(launcher): State<Arc<Launcher>>,
    body: axum::body::Bytes,
) -> Result<Json<Value>, Failed> {
    let bad = |why: String| Failed(StatusCode::BAD_REQUEST, BAD_SET, why);
    let mut set: Set = serde_json::from_slice(&body)
        .map_err(|_| bad("say on, max and days, and nothing else".into()))?;
    let max = Share::parse(&set.max).map_err(bad)?;
    if set.days > MAX_DAYS {
        return Err(bad(format!(
            "days is at most {MAX_DAYS}; 0 keeps every file"
        )));
    }
    set.max = max.to_string();
    let was = settings_now(&launcher)?;
    // More than the disk has is no limit at all.
    if let (Share::Bytes(bytes), Some(room)) = (max, was["room_bytes"].as_u64()) {
        if set.on && was["max"] != set.max && bytes > room {
            return Err(bad(format!(
                "this server's disk has {} for them",
                crate::resources::human(room)
            )));
        }
    }
    launcher.set_files(set.clone()).await?;
    tracing::info!(on = set.on, max = %set.max, days = set.days, "robots' files: set from the panel");
    if set.on && was["on"] == false {
        launcher.watch_files(true).await;
    }
    settings(State(launcher)).await
}

async fn summary(State(launcher): State<Arc<Launcher>>) -> Result<Json<Value>, Failed> {
    let storage = storage_of(&launcher)?;
    apart(move || {
        let book = &launcher.files;
        let running = launcher.store().files_in_use().map_err(not_done)?;
        let used_at = launcher.store().files_used_at().map_err(not_done)?;
        // One whose folder was made a moment ago is not measured yet.
        let mut names = Dir::open(&storage.robots())
            .and_then(|dir| dir.texts())
            .unwrap_or_default();
        names.sort();
        let robots: Vec<Value> = names
            .into_iter()
            .map(|name| {
                let size = book.of(&name);
                let job = running.iter().find(|(robot, _)| same_robot(robot, &name));
                json!({
                    "name": name,
                    "files": size.map(|size| size.files),
                    "bytes": size.map(|size| size.bytes),
                    "last_used_at": used_at.get(&name),
                    "job": job.map(|(_, job)| job),
                })
            })
            .collect();
        let used = book.used();
        Ok(Json(json!({
            "folder": storage.dir.display().to_string(),
            "used_bytes": used,
            "limit_bytes": storage.limit(used.unwrap_or(0)),
            "days": storage.days,
            // false: the files of a robot that runs are not deleted by age.
            "reads_kept": *book.reads.lock().expect("files"),
            "shared": *book.shared.lock().expect("files"),
            "robots": robots,
            // 1.8.0: 0 while the disk is low, when a delete is for good.
            "undo_days": storage.undo_days(launcher.settings().min_free_disk),
            "sent": *book.sent.lock().expect("files"),
            "deleted": storage.deleted_list(launcher.now()),
        })))
    })
    .await
}

async fn list(
    State(launcher): State<Arc<Launcher>>,
    Query(which): Query<Which>,
) -> Result<Json<Value>, Failed> {
    let storage = storage_of(&launcher)?;
    apart(move || {
        let robot = whose(&which)?;
        let below = match which.path.as_deref().filter(|path| !path.is_empty()) {
            Some(path) => parts(path).ok_or_else(not_found)?,
            None => Vec::new(),
        };
        let dir = top_of(&storage, robot.as_deref())
            .and_then(|dir| dir.below(&below))
            .map_err(io)?;
        let mut entries: Vec<(bool, Option<i64>, String, u64)> = Vec::new();
        let mut skipped = 0;
        for name in dir.names().map_err(io)? {
            let meta = std::fs::symlink_metadata(dir.at().join(&name));
            let plain =
                |meta: &Metadata| (meta.is_dir() || meta.is_file()) && !crate::temp::is_link(meta);
            match (name.into_string(), meta) {
                (Ok(name), Ok(meta)) if plain(&meta) && parts(&name).is_some() => {
                    let at = meta.modified().ok().and_then(unix);
                    entries.push((meta.is_dir(), at, name, meta.len()));
                }
                _ => skipped += 1,
            }
        }
        // Folders first, then the newest.
        entries.sort_by(|a, b| (b.0, b.1, &a.2).cmp(&(a.0, a.1, &b.2)));
        let truncated = entries.len() > LIST_MAX;
        entries.truncate(LIST_MAX);
        let entries: Vec<Value> = entries
            .into_iter()
            .map(|(folder, at, name, bytes)| {
                json!({"name": name, "folder": folder, "modified_at": at,
                    "bytes": (!folder).then_some(bytes)})
            })
            .collect();
        Ok(Json(json!({
            "entries": entries,
            // Links and names a request cannot carry.
            "skipped": skipped,
            "truncated": truncated,
        })))
    })
    .await
}

async fn give(
    State(launcher): State<Arc<Launcher>>,
    Query(which): Query<Which>,
) -> Result<Response, Failed> {
    let storage = storage_of(&launcher)?;
    let (file, bytes) = apart(move || {
        let robot = whose(&which)?;
        let path = which.path.unwrap_or_default();
        let (name, above) = split(&path).ok_or_else(not_found)?;
        let file = top_of(&storage, robot.as_deref())
            .and_then(|dir| dir.below(&above))
            .and_then(|dir| dir.file(name))
            .map_err(io)?;
        let bytes = file.metadata().map_err(io)?.len();
        Ok((file, bytes))
    })
    .await?;
    // Its name may be a client's: the log has its size.
    tracing::info!(bytes, "a file of a robot's folder was given");
    Ok(crate::outputs::stream(file, bytes))
}

/// One zip at a time: each takes the disk its folder does.
static ZIPPING: tokio::sync::Semaphore = tokio::sync::Semaphore::const_new(1);

/// A folder of a robot's, whole, or of the shared one (1.8.0). A robot that
/// runs is not held: each file goes as it is when it is read.
async fn zip(
    State(launcher): State<Arc<Launcher>>,
    Query(which): Query<Which>,
) -> Result<Response, Failed> {
    use crate::zipped::{lengths, MISSED, MOST_ZIPPED};
    let storage = storage_of(&launcher)?;
    let robot = whose(&which)?;
    let _one = ZIPPING.acquire().await.map_err(not_done)?;
    let least = launcher.settings().min_free_disk;
    let (file, missed) = apart(move || {
        let below = match which.path.as_deref().filter(|path| !path.is_empty()) {
            Some(path) => parts(path).ok_or_else(not_found)?,
            None => Vec::new(),
        };
        let dir = top_of(&storage, robot.as_deref())
            .and_then(|dir| dir.below(&below))
            .map_err(io)?;
        let not_zipped = |why: String| Failed(StatusCode::CONFLICT, NOT_ZIPPED, why);
        let size = lengths(&dir);
        let free = storage.disk_free().unwrap_or(u64::MAX);
        if size > MOST_ZIPPED || free < size.saturating_add(least) {
            return Err(not_zipped(format!(
                "this folder has {}, too much for one download here",
                crate::resources::human(size)
            )));
        }
        let to = storage
            .trash()
            .join(format!("{}.zip", crate::launcher::random_id()));
        let made = crate::zipped::zip(&dir, &to);
        // Open, it is read to the end; its name is of no more use.
        let opened = made.and_then(|missed| Ok((File::open(&to)?, missed)));
        let _ = std::fs::remove_file(&to);
        opened.map_err(|err| not_zipped(err.to_string()))
    })
    .await?;
    let bytes = file.metadata().map_err(io)?.len();
    tracing::info!(bytes, missed, "a robot's folder was given as a zip");
    let mut answer = crate::outputs::stream(file, bytes);
    let headers = answer.headers_mut();
    let kind = header::HeaderValue::from_static("application/zip");
    headers.insert(header::CONTENT_TYPE, kind);
    if missed > 0 {
        headers.insert(MISSED, missed.into());
    }
    Ok(answer)
}

/// The last name of a path and the folders before it.
fn split(path: &str) -> Option<(&str, Vec<&str>)> {
    let mut all = parts(path)?;
    let name = all.pop()?;
    Some((name, all))
}

/// The body becomes the file, whole or not at all, over the one that is
/// there. Not in the folder of a robot that runs.
async fn put(
    State(launcher): State<Arc<Launcher>>,
    Query(which): Query<Which>,
    request: Request,
) -> Result<Json<Value>, Failed> {
    let storage = storage_of(&launcher)?;
    let robot = whose(&which)?;
    let path = which.path.clone().unwrap_or_default();
    if split(&path).is_none() {
        return Err(bad_name(
            "path is the file's name, below the folder, with no ..",
        ));
    }
    let length = request
        .headers()
        .get(header::CONTENT_LENGTH)
        .and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
    let too_large = || {
        Failed(
            StatusCode::PAYLOAD_TOO_LARGE,
            TOO_LARGE,
            format!("{MAX_UPLOAD} bytes is the most a file sent here may have"),
        )
    };
    let Some(length) = length else {
        return Err(Failed(
            StatusCode::LENGTH_REQUIRED,
            TOO_LARGE,
            "say the file's size: Content-Length".into(),
        ));
    };
    if length > MAX_UPLOAD {
        return Err(too_large());
    }
    room_for(&launcher, &storage, robot.as_deref(), length)?;
    // The folder is made while no job of this robot starts.
    let (to, of) = (path.clone(), robot.clone());
    let (part, file) = launcher
        .while_robot_rests(robot.as_deref(), move || {
            Part::open(&storage, of.as_deref(), &to)
        })
        .await??;
    receive(file, request.into_body(), length).await?;
    apart(move || {
        let (name, _) = split(&path).ok_or_else(not_found)?;
        std::fs::rename(part.dir.at().join(&part.name), part.dir.at().join(name)).map_err(io)
    })
    .await?;
    launcher.measure_files(robot).await;
    tracing::info!(bytes = length, "a file was put in a robot's folder");
    Ok(Json(json!({"bytes": length})))
}

/// A file on its way in, under a name of its own beside where it goes. What
/// did not arrive whole goes with it, the caller hanging up included.
struct Part {
    dir: Dir,
    name: String,
}

impl Part {
    fn open(storage: &Storage, robot: Option<&str>, path: &str) -> Result<(Self, File), Failed> {
        let (_, above) = split(path).ok_or_else(not_found)?;
        storage.ready().map_err(io)?;
        // The shared folder is read by any user of a container, and written
        // by none.
        let (top, folder, plain) = match robot {
            Some(robot) => (
                Dir::open(&storage.robots()).and_then(|dir| dir.make(robot, 0o777)),
                0o777,
                0o666,
            ),
            None => (Dir::open(&storage.shared()), 0o755, 0o644),
        };
        let dir = above
            .iter()
            .try_fold(top.map_err(io)?, |dir, name| dir.make(name, folder))
            .map_err(io)?;
        let name = format!("{PART}{}-{}", *THIS_RUN, crate::launcher::random_id());
        let file = File::options()
            .write(true)
            .create_new(true)
            .open(dir.at().join(&name))
            .map_err(io)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            file.set_permissions(std::fs::Permissions::from_mode(plain))
                .map_err(io)?;
        }
        #[cfg(not(unix))]
        let _ = plain;
        Ok((Self { dir, name }, file))
    }
}

impl Drop for Part {
    fn drop(&mut self) {
        let _ = std::fs::remove_file(self.dir.at().join(&self.name));
    }
}

/// Refused before a byte is read: past the robots' limit, or the machine's
/// own room on the disk.
fn room_for(
    launcher: &Launcher,
    storage: &Storage,
    robot: Option<&str>,
    bytes: u64,
) -> Result<(), Failed> {
    let full = |why: String| Failed(StatusCode::INSUFFICIENT_STORAGE, FULL, why);
    if robot.is_some() {
        let used = launcher.files.used().unwrap_or(0);
        let limit = storage.limit(used);
        if used.saturating_add(bytes) > limit {
            return Err(full(Refusal::Full { used, limit }.to_string()));
        }
    }
    if storage
        .disk_free()
        .is_some_and(|free| free < launcher.settings().min_free_disk.saturating_add(bytes))
    {
        return Err(full("this machine's disk has no room for it".into()));
    }
    Ok(())
}

async fn receive(file: File, body: Body, length: u64) -> Result<(), Failed> {
    let (send, mut chunks) = tokio::sync::mpsc::channel::<axum::body::Bytes>(4);
    let writing = tokio::task::spawn_blocking(move || {
        let mut file = file;
        while let Some(chunk) = chunks.blocking_recv() {
            file.write_all(&chunk)?;
        }
        file.sync_all()
    });
    let mut body = body.into_data_stream();
    let mut got = 0u64;
    let mut broken = false;
    while let Some(chunk) = body.next().await {
        let Ok(chunk) = chunk else {
            broken = true;
            break;
        };
        got += chunk.len() as u64;
        if got > length || send.send(chunk).await.is_err() {
            broken = true;
            break;
        }
    }
    drop(send);
    match writing.await {
        Ok(Ok(())) if !broken && got == length => Ok(()),
        Ok(Err(err)) => Err(io(err)),
        _ => Err(not_done("the file did not arrive whole")),
    }
}

/// A robot's whole folder, or one file or folder of it or of the shared one.
/// It is out of the way at once, and kept for some days ([`deleted`]); where
/// the disk is low it goes for good, its blocks after the answer.
async fn delete(
    State(launcher): State<Arc<Launcher>>,
    Query(which): Query<Which>,
) -> Result<Json<Value>, Failed> {
    let storage = storage_of(&launcher)?;
    let robot = whose(&which)?;
    let path = which.path.clone().filter(|path| !path.is_empty());
    if robot.is_none() && path.is_none() {
        return Err(bad_name("the shared folder itself stays: say path="));
    }
    let whole = path.is_none();
    let of = robot.clone();
    let days = storage.undo_days(launcher.settings().min_free_disk);
    let what = deleted::What::new(&robot, &path, launcher.now());
    let id = launcher
        .while_robot_rests(robot.as_deref(), move || {
            storage.ready().map_err(io)?;
            let from = match &path {
                None => {
                    let dir = Dir::open(&storage.robots()).map_err(io)?;
                    (dir, of.clone().unwrap_or_default())
                }
                Some(path) => {
                    let (name, above) = split(path).ok_or_else(not_found)?;
                    let dir = top_of(&storage, of.as_deref())
                        .and_then(|dir| dir.below(&above))
                        .map_err(io)?;
                    (dir, name.to_string())
                }
            };
            storage.put_away(&from.0, &from.1, what).map_err(io)
        })
        .await??;
    if let Some(robot) = robot.as_deref().filter(|_| whole) {
        let _ = launcher.store().forget_files(robot);
    }
    launcher.measure_files(robot).await;
    tracing::info!(whole, days, "files of a robot's folder were deleted");
    let after = launcher.clone();
    let of_it = id.clone();
    tokio::spawn(async move { after.after_delete(of_it, days == 0).await });
    Ok(Json(json!({
        "deleted": true,
        "undo_days": days,
        "id": (days > 0).then_some(id),
    })))
}

/// `remove_dir_all` follows no link.
pub(crate) fn discard(path: &Path) {
    let folder = std::fs::symlink_metadata(path).is_ok_and(|meta| meta.is_dir());
    let done = match folder {
        true => std::fs::remove_dir_all(path),
        false => std::fs::remove_file(path),
    };
    if let Err(err) = done {
        tracing::warn!(error = %err, "deleted files still take room: tried again at the next start");
    }
}

impl From<LaunchError> for Failed {
    fn from(err: LaunchError) -> Self {
        match err {
            LaunchError::Files(refusal @ Refusal::InUse { .. }) => {
                Failed(StatusCode::CONFLICT, IN_USE, refusal.to_string())
            }
            err => not_done(err),
        }
    }
}

impl Launcher {
    /// Under the slot lock, as an edit of the capacity: each writes the store
    /// and then puts all of it in force.
    async fn set_files(&self, set: Set) -> Result<(), Failed> {
        let _guard = self.slots_guard().await;
        let Some(config) = &self.settings().robot_files_config else {
            return Err(not_found());
        };
        if set.on {
            // Seen now, by who turns it on, and not by the first robot.
            config.storage.ready().map_err(|err| {
                let shown = config.storage.dir.display();
                Failed(StatusCode::CONFLICT, FOLDER, format!("{shown}: {err}"))
            })?;
        }
        let base = Set::of(config.on, &config.storage);
        let kept = serde_json::to_string(&Kept { set, base }).map_err(not_done)?;
        self.store().worker_meta(KEPT, &kept).map_err(not_done)?;
        self.apply_capacity().map_err(not_done)
    }

    /// Runs `change` while no job of `robot` runs or can start.
    async fn while_robot_rests<T: Send + 'static>(
        &self,
        robot: Option<&str>,
        change: impl FnOnce() -> T + Send + 'static,
    ) -> Result<T, LaunchError> {
        let _guard = self.slots_guard().await;
        if let Some(robot) = robot {
            self.robot_rests(robot)?;
        }
        tokio::task::spawn_blocking(change)
            .await
            .map_err(|err| LaunchError::Unavailable(err.to_string()))
    }

    /// No unfinished job has the folder of `robot`. Read inside the slot lock.
    pub(crate) fn robot_rests(&self, robot: &str) -> Result<(), LaunchError> {
        let running = self
            .store()
            .files_in_use()
            .map_err(|err| LaunchError::Unavailable(err.to_string()))?;
        match running
            .into_iter()
            .find(|(name, _)| same_robot(name, robot))
        {
            Some((robot, job)) => Err(LaunchError::Files(Refusal::InUse { robot, job })),
            None => Ok(()),
        }
    }

    /// The robots keep less than their limit, as measured last.
    pub(crate) fn files_have_room(&self) -> Result<(), LaunchError> {
        let (Some(storage), Some(used)) = (&self.effective().robot_files, self.files.used()) else {
            return Ok(());
        };
        let limit = storage.limit(used);
        match used >= limit {
            true => Err(LaunchError::Files(Refusal::Full { used, limit })),
            false => Ok(()),
        }
    }

    /// Looks at one robot's folder again, or at the shared one.
    pub(crate) async fn measure_files(&self, robot: Option<String>) {
        let Some(storage) = self.effective().robot_files.clone() else {
            return;
        };
        let book = self.files.clone();
        let _ = tokio::task::spawn_blocking(move || match robot {
            Some(robot) => book.measure(&storage, &robot),
            None => book.measure_shared(&storage),
        })
        .await;
    }

    /// What a restart left half deleted, the micro apps' included: there with
    /// the robots' files off too.
    pub(crate) async fn empty_trash(&self) {
        let Some(config) = &self.settings().robot_files_config else {
            return;
        };
        let trash = config.storage.trash();
        let _ = tokio::task::spawn_blocking(move || {
            for left in std::fs::read_dir(trash).into_iter().flatten().flatten() {
                discard(&left.path());
            }
        })
        .await;
    }

    /// The first look, once the service is up, with what a cut send left;
    /// then, now and again, the folders of the robots that run.
    pub(crate) async fn watch_files(&self, first: bool) {
        let Some(storage) = self.effective().robot_files.clone() else {
            return;
        };
        let book = self.files.clone();
        let running = self.store().files_in_use().unwrap_or_default();
        let _ = tokio::task::spawn_blocking(move || {
            if !first {
                for (robot, _) in running {
                    book.measure(&storage, &robot);
                }
                return;
            }
            if let Err(err) = storage.ready() {
                tracing::warn!(error = %err, folder = %storage.dir.display(), "robot_files: the folder cannot be used");
            }
            storage.clean_cut();
            *book.reads.lock().expect("files") = Some(keeps_reads(&storage.trash()));
            book.measure_all(&storage);
        })
        .await;
    }

    /// The part of the cleanup that is the robots': how many files went.
    pub(crate) async fn clean_files(&self) -> u64 {
        let Some(storage) = self.effective().robot_files.clone() else {
            return 0;
        };
        let (book, store) = (self.files.clone(), self.store().clone());
        let at = self.now();
        let now = UNIX_EPOCH + Duration::from_secs(at.max(0) as u64);
        tokio::task::spawn_blocking(move || {
            let reads = keeps_reads(&storage.trash());
            *book.reads.lock().expect("files") = Some(reads);
            // Not known is not "never ran".
            let last_runs = store.files_used_at();
            let gone = storage.clean_old(now, |robot| {
                let rests = store
                    .files_in_use()
                    .is_ok_and(|running| !running.iter().any(|(name, _)| same_robot(name, robot)));
                rests
                    && last_runs.as_ref().is_ok_and(|runs| {
                        let last = runs.iter().filter(|(name, _)| same_robot(name, robot));
                        let last = last.map(|(_, at)| *at).max();
                        !may_read(reads, last, at, storage.days)
                    })
            });
            book.measure_all(&storage);
            if gone.files > 0 {
                tracing::info!(
                    files = gone.files,
                    freed_bytes = gone.bytes,
                    days = storage.days,
                    "old files of the robots deleted"
                );
            }
            gone.files
        })
        .await
        .unwrap_or(0)
    }

    /// For `/health`: null while it is off.
    pub(crate) fn files_health(&self) -> Value {
        let Some(storage) = &self.effective().robot_files else {
            return Value::Null;
        };
        let used = self.files.used();
        json!({
            "used_bytes": used,
            "limit_bytes": storage.limit(used.unwrap_or(0)),
            "robots": self.files.count(),
            // 1.8.0: the one that keeps the most.
            "largest": self.files.largest().map(|(name, bytes)| json!({"name": name, "bytes": bytes})),
            "days": storage.days,
            // 1.9.0: the files to share, which have as much room of their own.
            "sent": *self.files.sent.lock().expect("files"),
        })
    }
}

#[cfg(test)]
mod tests;
