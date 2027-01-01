//! One SQLite file for job history. The Docker daemon remains the source of
//! truth for how many slots are taken.

mod capacity;
mod jobs;
mod managed;
mod repeats;

use crate::{REASON_START_FAILED, REASON_TIMEOUT};
use rusqlite::{params, Connection, OptionalExtension};
use std::collections::HashMap;
use std::path::Path;
use std::sync::Mutex;

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct JobRecord {
    pub id: String,
    pub image: String,
    pub image_id: Option<String>,
    pub job_key: Option<String>,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub exit_code: Option<i64>,
    pub reason: Option<String>,
    pub callback_url: Option<String>,
    pub logs: Option<String>,
    /// Docker confirmed the kernel killed a process of this container for
    /// memory. False for every other end, a plain SIGKILL included.
    pub oom_killed: bool,
    /// CPU time the job used, in milliseconds, and the most memory it held,
    /// in bytes: from readings every 30 seconds while it ran, so the last
    /// seconds and a short peak can be missed. None: no reading (a job that
    /// ended within its first seconds, or a history from before 0.2.19).
    pub cpu_ms: Option<u64>,
    pub memory_peak: Option<u64>,
    /// Bytes the job received and sent on the network, from the same
    /// readings. Not the pull of its image. None: not read (also before 0.2.23).
    pub network_bytes: Option<u64>,
    /// Bytes the job wrote inside its container (its layer, `SizeRw`), read
    /// as the container is removed. None: not read (also before 0.2.24).
    pub disk_bytes: Option<u64>,
    /// While its image downloads: the bytes so far and the size of the
    /// layers Docker has named until then, which grows as it names more.
    /// None once the pull is over (and before 0.2.25).
    pub pull: Option<(u64, u64)>,
    /// A small script of the web panel (0.4.12): the panel's mark of this
    /// server, the end of the run's id there (`crate::quick::known_as`).
    pub run_mark: Option<String>,
}

/// Something that happened to the machine or to a job's resources, kept for
/// the owner and for a report: what, when, and the numbers. Never a job's
/// env, command or output.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Incident {
    pub at: i64,
    pub kind: String,
    pub detail: String,
}

/// The most incidents kept. Older ones go when a new one is written.
pub const MAX_INCIDENTS: usize = 200;

impl JobRecord {
    pub fn is_finished(&self) -> bool {
        self.ended_at.is_some()
    }

    pub fn status(&self) -> &'static str {
        if self.is_finished() {
            "exited"
        } else {
            "running"
        }
    }

    pub fn duration_secs(&self) -> Option<i64> {
        self.ended_at
            .map(|end| end.saturating_sub(self.started_at).max(0))
    }
}

/// Counts over the rows the history still holds.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize)]
pub struct Delivery {
    /// Jobs that ended with reason `interrupted`.
    pub interrupted: u64,
    /// Of those, the ones whose callback was not answered (yet, or ever).
    pub interrupted_unnotified: u64,
    /// Callbacks still being retried.
    pub pending: u64,
    /// Callbacks the worker gave up on.
    pub failed: u64,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct JobCounts {
    pub started: u64,
    pub finished: u64,
    pub timeouts: u64,
}

#[derive(Debug)]
pub struct NewJob {
    pub id: String,
    pub image: String,
    pub job_key: Option<String>,
    pub started_at: i64,
    pub callback_url: Option<String>,
    /// The managed container definition this run belongs to. None for a
    /// pushed or polled job.
    pub managed: Option<String>,
    /// The memory limit its container gets, in bytes. None: no limit.
    pub memory_limit: Option<i64>,
    /// What admission keeps for it (0.4.9). None: its whole limit.
    pub memory_reserved: Option<i64>,
    /// Its request named the limit.
    pub memory_named: bool,
    /// The caller's `concurrency_key`: at most `max_jobs_per_key` unfinished
    /// rows carry the same one.
    pub concurrency_key: Option<String>,
    /// The repeat this run belongs to (`src/repeat.rs`). None for any
    /// other job.
    pub repeat: Option<String>,
    /// A name for people (0.2.67): `COMPUTERNAME` of the request's env,
    /// cleaned by `launcher::job_label`. None when it named none.
    pub label: Option<String>,
    /// `JobRecord::run_mark`.
    pub run_mark: Option<String>,
    /// The robot whose folder of files it has (1.1.0, `src/robotfiles.rs`).
    pub files: Option<String>,
}

/// The newest job of an image: when, and how it ended if it did.
#[derive(Debug, Clone, PartialEq, Eq, serde::Serialize)]
pub struct LastRun {
    pub id: String,
    pub started_at: i64,
    pub ended_at: Option<i64>,
    pub exit_code: Option<i64>,
    pub reason: Option<String>,
}

/// A job that has not ended, for `GET /v1/jobs?state=running`: its row and
/// its `concurrency_key`.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Unfinished {
    pub job: JobRecord,
    pub concurrency_key: Option<String>,
    /// The repeat it is a run of, if any.
    pub repeat: Option<String>,
    /// Its name for people (0.2.67), if the request gave one.
    pub label: Option<String>,
}

/// A repeat (`src/repeat.rs`): a pushed request a server starts again
/// after each run ends. `request` holds the env: it never leaves the
/// history, and goes when the repeat is stopped.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct RepeatRow {
    pub paused_until: i64,
    pub env_revision: i64,
    pub env_edit_id: Option<String>,
    pub id: String,
    pub job_key: Option<String>,
    pub request: String,
    pub plan: String,
    pub created_at: i64,
    pub runs: i64,
    /// Runs in a row whose container could not even be created.
    pub failures: i64,
    pub last_job: Option<String>,
    /// The last run whose end was counted.
    pub accounted_job: Option<String>,
    /// The next start is due at this time.
    pub next_at: i64,
    /// Why the last start did not happen. Words of this program only.
    pub note: Option<String>,
    /// 0.2.63: the job that took the turn this repeat gave. While it runs
    /// the repeat waits; when it ends the repeat is owed the next slot.
    pub lent_to: Option<String>,
    /// 0.2.63: it may give its turn when it is due: it has `yield` and its
    /// last run was idle. Cleared when it is lent, run now or started.
    pub may_yield: bool,
}

/// A repeat giving its turn: `?1` now, `?2` whether pushes are refused.
const YIELDING: &str =
    "r.paused_until <= ?1 AND ?2 AND r.may_yield = 1 AND r.lent_to IS NULL AND r.next_at <= ?1
   AND NOT EXISTS (SELECT 1 FROM jobs j WHERE j.id = r.last_job AND j.ended_at IS NULL)";

const REPEAT_COLUMNS: &str = "id, job_key, request, plan, created_at, runs, failures, last_job, accounted_job, next_at, note, lent_to, may_yield, env_revision, env_edit_id, paused_until";

fn map_repeat(row: &rusqlite::Row<'_>) -> rusqlite::Result<RepeatRow> {
    Ok(RepeatRow {
        id: row.get(0)?,
        job_key: row.get(1)?,
        request: row.get(2)?,
        plan: row.get(3)?,
        created_at: row.get(4)?,
        runs: row.get(5)?,
        failures: row.get(6)?,
        last_job: row.get(7)?,
        accounted_job: row.get(8)?,
        next_at: row.get(9)?,
        note: row.get(10)?,
        lent_to: row.get(11)?,
        may_yield: row.get::<_, i64>(12)? != 0,
        env_revision: row.get(13)?,
        env_edit_id: row.get(14)?,
        paused_until: row.get(15)?,
    })
}

#[derive(Debug, thiserror::Error)]
pub enum StoreError {
    #[error("{0}")]
    Sql(String),
    #[error("job_key already exists")]
    Conflict,
    /// The machine is in the other mode: a managed run while it takes jobs,
    /// or a job while it runs managed containers. Nothing was written.
    #[error("the machine is in the other mode")]
    Mode,
}

/// One managed container definition and what the worker knows about it.
/// `spec` is the definition as JSON, without secret values; `secrets` is
/// the JSON object of those values and leaves this file only as a
/// container's env.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct ManagedRow {
    pub name: String,
    pub spec: String,
    pub secrets: String,
    pub enabled: bool,
    /// Stopped by a person: nothing starts it but a person.
    pub held: bool,
    pub start_requested: bool,
    pub stop_requested: bool,
    /// Runs in a row that did not last.
    pub failures: i64,
    /// The last run whose end was counted.
    pub accounted_job: Option<String>,
    pub last_job: Option<String>,
    pub last_started_at: Option<i64>,
    /// No automatic start before this.
    pub next_attempt_at: i64,
    /// Why the last start did not happen. Words of this program only.
    pub note: Option<String>,
}

pub struct Store {
    conn: Mutex<Connection>,
}

/// The capacity the panel set (0.4.9; slots since 0.3.5): None, the config's.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq)]
pub struct CapacityState {
    pub revision: i64,
    pub max_slots: Option<usize>,
    pub job_memory: Option<u64>,
    pub free_memory: Option<u64>,
}

const CHANGE_COLUMNS: &str = "revision, operation_id, at, previous, max_slots, \
    previous_job_memory, job_memory, previous_free_memory, free_memory";

fn capacity_state(conn: &Connection) -> Result<CapacityState, StoreError> {
    let bytes = |v: Option<i64>| v.map(|n| n.max(0) as u64);
    conn.query_row(
        "SELECT revision, CASE WHEN active THEN max_slots END,
           CASE WHEN job_memory_set THEN job_memory END,
           CASE WHEN free_memory_set THEN free_memory END
         FROM slot_changes ORDER BY revision DESC LIMIT 1",
        [],
        |row| {
            Ok(CapacityState {
                revision: row.get(0)?,
                max_slots: row.get::<_, Option<u16>>(1)?.map(usize::from),
                job_memory: bytes(row.get(2)?),
                free_memory: bytes(row.get(3)?),
            })
        },
    )
    .optional()
    .map(|state| state.unwrap_or_default())
    .map_err(sql)
}

impl Store {
    pub fn open(path: &Path) -> Result<Self, StoreError> {
        if let Some(parent) = path.parent() {
            if !parent.as_os_str().is_empty() {
                std::fs::create_dir_all(parent).map_err(|err| StoreError::Sql(err.to_string()))?;
            }
        }
        // Created 600 before SQLite opens it: SQLite gives its `-wal` and
        // `-shm` files the database's own mode (#116).
        #[cfg(unix)]
        {
            use std::os::unix::fs::OpenOptionsExt;
            let _ = std::fs::OpenOptions::new()
                .write(true)
                .create(true)
                .truncate(false)
                .mode(0o600)
                .open(path);
        }
        let conn = Connection::open(path).map_err(sql)?;
        conn.busy_timeout(std::time::Duration::from_secs(5))
            .map_err(sql)?;
        conn.execute_batch(
            "
            PRAGMA journal_mode = WAL;
            PRAGMA secure_delete = ON;
            CREATE TABLE IF NOT EXISTS jobs (
                id TEXT PRIMARY KEY,
                image TEXT NOT NULL,
                job_key TEXT,
                started_at INTEGER NOT NULL,
                ended_at INTEGER,
                exit_code INTEGER,
                reason TEXT,
                callback_url TEXT,
                logs TEXT
            );
            CREATE UNIQUE INDEX IF NOT EXISTS jobs_job_key
                ON jobs(job_key) WHERE job_key IS NOT NULL;
            CREATE INDEX IF NOT EXISTS jobs_ended_at ON jobs(ended_at);
            CREATE TABLE IF NOT EXISTS meta (
                key TEXT PRIMARY KEY,
                value TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS slot_changes (
                revision INTEGER PRIMARY KEY,
                operation_id TEXT NOT NULL UNIQUE,
                at INTEGER NOT NULL,
                previous INTEGER NOT NULL,
                max_slots INTEGER NOT NULL,
                active INTEGER NOT NULL DEFAULT 1
            );
            CREATE TABLE IF NOT EXISTS auth_failures (
                ip TEXT PRIMARY KEY,
                failures INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS bans (
                ip TEXT PRIMARY KEY,
                banned_until INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS incidents (
                at INTEGER NOT NULL,
                kind TEXT NOT NULL,
                detail TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS managed (
                name TEXT PRIMARY KEY,
                spec TEXT NOT NULL,
                secrets TEXT NOT NULL DEFAULT '{}',
                enabled INTEGER NOT NULL DEFAULT 0,
                held INTEGER NOT NULL DEFAULT 0,
                start_requested INTEGER NOT NULL DEFAULT 0,
                stop_requested INTEGER NOT NULL DEFAULT 0,
                failures INTEGER NOT NULL DEFAULT 0,
                accounted_job TEXT,
                last_job TEXT,
                last_started_at INTEGER,
                next_attempt_at INTEGER NOT NULL DEFAULT 0,
                note TEXT
            );
            CREATE TABLE IF NOT EXISTS memory_hours (
                slot INTEGER PRIMARY KEY,
                at INTEGER NOT NULL,
                lowest INTEGER NOT NULL,
                total INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS memory_waits (
                day INTEGER PRIMARY KEY,
                secs INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS images (
                image TEXT PRIMARY KEY,
                last_used INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS apps (
                name TEXT PRIMARY KEY,
                app TEXT NOT NULL
            );
            CREATE TABLE IF NOT EXISTS robot_files (
                name TEXT PRIMARY KEY,
                last_used INTEGER NOT NULL
            );
            CREATE TABLE IF NOT EXISTS repeats (
                id TEXT PRIMARY KEY,
                job_key TEXT UNIQUE,
                request TEXT NOT NULL,
                plan TEXT NOT NULL,
                created_at INTEGER NOT NULL,
                runs INTEGER NOT NULL DEFAULT 0,
                failures INTEGER NOT NULL DEFAULT 0,
                last_job TEXT,
                accounted_job TEXT,
                next_at INTEGER NOT NULL,
                note TEXT
            );
            ",
        )
        .map_err(sql)?;
        // The images of a history older than 0.2.22 are known from its jobs;
        // an image whose jobs were already purged is not, and stays.
        conn.execute(
            "INSERT OR IGNORE INTO images (image, last_used)
             SELECT image, MAX(started_at) FROM jobs GROUP BY image",
            [],
        )
        .map_err(sql)?;
        // A history written before 0.2.11 has no such column. Its rows keep
        // NULL: their callbacks were sent, or not, by the old three tries.
        // The same for `oom_killed`, added in 0.2.13: NULL reads as false,
        // and for `managed`: NULL is a pushed or polled job. `cpu_ms` and
        // `memory_peak`, 0.2.19, `network_bytes`, 0.2.23, and `disk_bytes`,
        // 0.2.24: NULL is "not measured". `pull_done` and `pull_total`,
        // 0.2.25, are NULL but while an image downloads. `memory_limit`,
        // 0.2.33: NULL is no limit, or a row older than the column.
        // `concurrency_key`, 0.2.34: NULL is a job that named none.
        // `repeat`, 0.2.60: NULL is a job that is no run of a repeat.
        // `label`, 0.2.67: NULL is a job whose request named none.
        for column in [
            "callback_state TEXT",
            "oom_killed INTEGER",
            "managed TEXT",
            "cpu_ms INTEGER",
            "memory_peak INTEGER",
            "network_bytes INTEGER",
            "disk_bytes INTEGER",
            "pull_done INTEGER",
            "pull_total INTEGER",
            "memory_limit INTEGER",
            "concurrency_key TEXT",
            "repeat TEXT",
            "label TEXT",
            "image_id TEXT",
            // 0.4.9: what admission kept for it, NULL its whole limit; and
            // whether its request named that limit.
            "memory_reserved INTEGER",
            "memory_named INTEGER",
            // 0.4.12: NULL is a job that is no small script of a web panel.
            "run_mark TEXT",
            // 1.1.0: the robot whose folder of files it has; NULL none.
            "files TEXT",
        ] {
            match conn.execute(&format!("ALTER TABLE jobs ADD COLUMN {column}"), []) {
                Ok(_) => {}
                Err(err) if err.to_string().contains("duplicate column") => {}
                Err(err) => return Err(sql(err)),
            }
        }
        // `lent_to` and `may_yield`, 0.2.63: a repeat of 0.2.60 never gave
        // its turn.
        for column in [
            "lent_to TEXT",
            "may_yield INTEGER NOT NULL DEFAULT 0",
            "env_revision INTEGER NOT NULL DEFAULT 0",
            "env_edit_id TEXT",
            "paused_until INTEGER NOT NULL DEFAULT 0",
        ] {
            match conn.execute(&format!("ALTER TABLE repeats ADD COLUMN {column}"), []) {
                Ok(_) => {}
                Err(err) if err.to_string().contains("duplicate column") => {}
                Err(err) => return Err(sql(err)),
            }
        }
        // 0.4.9: the memory of a job and of the machine beside the slots, as
        // changed and before; whether the panel set each; and the config then.
        for column in [
            "previous_job_memory INTEGER",
            "job_memory INTEGER",
            "job_memory_set INTEGER NOT NULL DEFAULT 0",
            "previous_free_memory INTEGER",
            "free_memory INTEGER",
            "free_memory_set INTEGER NOT NULL DEFAULT 0",
            "base TEXT",
        ] {
            match conn.execute(&format!("ALTER TABLE slot_changes ADD COLUMN {column}"), []) {
                Ok(_) => {}
                Err(err) if err.to_string().contains("duplicate column") => {}
                Err(err) => return Err(sql(err)),
            }
        }
        // Read in the slot lock for each push: everything it asks is in it.
        conn.execute(
            "CREATE INDEX IF NOT EXISTS jobs_task
             ON jobs(image, repeat, label, ended_at, memory_peak, oom_killed)",
            [],
        )
        .map_err(sql)?;
        // 0.3.0: a repeat's runs of today, counted on each listing.
        conn.execute(
            "CREATE INDEX IF NOT EXISTS jobs_repeat ON jobs(repeat, started_at)",
            [],
        )
        .map_err(sql)?;
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            // A history made before 0.2.64 may have them 644.
            let beside = |suffix: &str| {
                let mut name = path.as_os_str().to_owned();
                name.push(suffix);
                std::path::PathBuf::from(name)
            };
            for file in [path.to_path_buf(), beside("-wal"), beside("-shm")] {
                if file.exists() {
                    let _ = std::fs::set_permissions(&file, std::fs::Permissions::from_mode(0o600));
                }
            }
        }
        Ok(Self {
            conn: Mutex::new(conn),
        })
    }

    pub fn add_incident(&self, at: i64, kind: &str, detail: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.execute(
            "INSERT INTO incidents (at, kind, detail) VALUES (?1, ?2, ?3)",
            params![at, kind, detail],
        )
        .map_err(sql)?;
        conn.execute(
            "DELETE FROM incidents WHERE rowid NOT IN
             (SELECT rowid FROM incidents ORDER BY rowid DESC LIMIT ?1)",
            [MAX_INCIDENTS as i64],
        )
        .map_err(sql)?;
        Ok(())
    }

    /// The owner's memory in this hour of the week (`slot`, Monday 00:00 is
    /// 0): its lowest during the current pass of that hour. A row written
    /// more than two hours ago is the hour's previous pass, a week back,
    /// and is replaced.
    pub fn note_memory_hour(
        &self,
        slot: u32,
        at: i64,
        available: u64,
        total: u64,
    ) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.execute(
            "INSERT INTO memory_hours (slot, at, lowest, total) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(slot) DO UPDATE SET
               lowest = CASE WHEN memory_hours.at >= ?2 - 7200
                        THEN MIN(memory_hours.lowest, ?3) ELSE ?3 END,
               total = ?4, at = ?2",
            params![slot, at, available as i64, total as i64],
        )
        .map_err(sql)?;
        Ok(())
    }

    /// Every hour of the week with a reading since `since`.
    pub fn memory_hours(&self, since: i64) -> Result<Vec<crate::memory::Hour>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let mut stmt = conn
            .prepare("SELECT slot, lowest, total FROM memory_hours WHERE at >= ?1")
            .map_err(sql)?;
        let rows = stmt
            .query_map([since], |row| {
                Ok(crate::memory::Hour {
                    slot: row.get::<_, i64>(0)? as u32,
                    lowest: row.get::<_, i64>(1)? as u64,
                    total: row.get::<_, i64>(2)? as u64,
                })
            })
            .map_err(sql)?;
        rows.collect::<Result<_, _>>().map_err(sql)
    }

    /// Adds seconds a new job waited for memory to `day` (days since 1970
    /// on the PC's clock). Days older than 30 are dropped.
    pub fn add_memory_wait(&self, day: i64, secs: u64) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.execute(
            "INSERT INTO memory_waits (day, secs) VALUES (?1, ?2)
             ON CONFLICT(day) DO UPDATE SET secs = memory_waits.secs + ?2",
            params![day, secs as i64],
        )
        .map_err(sql)?;
        conn.execute("DELETE FROM memory_waits WHERE day < ?1", [day - 30])
            .map_err(sql)?;
        Ok(())
    }

    /// Seconds waited for memory on `day`, and over the seven days to it.
    pub fn memory_waited(&self, day: i64) -> Result<(u64, u64), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.query_row(
            "SELECT COALESCE(SUM(CASE WHEN day = ?1 THEN secs END), 0),
                    COALESCE(SUM(secs), 0)
             FROM memory_waits WHERE day > ?1 - 7 AND day <= ?1",
            [day],
            |row| Ok((row.get::<_, i64>(0)? as u64, row.get::<_, i64>(1)? as u64)),
        )
        .map_err(sql)
    }

    /// The newest incidents first.
    pub fn incidents(&self, limit: usize) -> Result<Vec<Incident>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let mut stmt = conn
            .prepare("SELECT at, kind, detail FROM incidents ORDER BY rowid DESC LIMIT ?1")
            .map_err(sql)?;
        let rows = stmt
            .query_map([limit as i64], |row| {
                Ok(Incident {
                    at: row.get(0)?,
                    kind: row.get(1)?,
                    detail: row.get(2)?,
                })
            })
            .map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    /// When the jobs killed for memory since `since` ended.
    /// The images whose last job started before `cutoff`: unused since.
    pub fn images_unused_since(&self, cutoff: i64) -> Result<Vec<String>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let mut stmt = conn
            .prepare("SELECT image FROM images WHERE last_used < ?1 ORDER BY image")
            .map_err(sql)?;
        let rows = stmt.query_map([cutoff], |row| row.get(0)).map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    /// An image prepared for jobs to come (`POST /v1/images/pull`) counts
    /// as used now, so the cleanup keeps it.
    pub fn touch_image(&self, image: &str, at: i64) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        note_image(&conn, image, at)
    }

    /// When the last job ended. None when no job ever did.
    pub fn last_ended_at(&self) -> Result<Option<i64>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.query_row("SELECT MAX(ended_at) FROM jobs", [], |row| row.get(0))
            .map_err(sql)
    }

    /// An image that was removed: a later job with it is a new first use.
    pub fn forget_image(&self, image: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.execute("DELETE FROM meta WHERE key=?1", [format!("pull:{image}")])
            .map_err(sql)?;
        conn.execute("DELETE FROM images WHERE image = ?1", [image])
            .map_err(sql)?;
        Ok(())
    }

    /// The last pass that removed what was unused: when, how many images,
    /// and the disk it gave back.
    pub fn cleanup(&self) -> Result<Option<Cleanup>, StoreError> {
        Ok(self
            .meta("cleanup")?
            .and_then(|text| serde_json::from_str(&text).ok()))
    }

    pub fn set_cleanup(&self, cleanup: &Cleanup) -> Result<(), StoreError> {
        let text = serde_json::to_string(cleanup).map_err(|e| StoreError::Sql(e.to_string()))?;
        let conn = self.conn.lock().expect("sqlite");
        conn.execute(
            "INSERT INTO meta (key, value) VALUES ('cleanup', ?1)
             ON CONFLICT(key) DO UPDATE SET value = ?1",
            [text],
        )
        .map_err(sql)?;
        Ok(())
    }

    pub fn oom_times(&self, since: i64) -> Result<Vec<i64>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let mut stmt = conn
            .prepare("SELECT at FROM incidents WHERE kind = 'oom' AND at >= ?1")
            .map_err(sql)?;
        let rows = stmt.query_map([since], |row| row.get(0)).map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    /// The micro apps, each as `apps::App` in JSON.
    pub(crate) fn apps(&self) -> Result<Vec<String>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let mut stmt = conn
            .prepare("SELECT app FROM apps ORDER BY name")
            .map_err(sql)?;
        let rows = stmt.query_map([], |row| row.get(0)).map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    pub(crate) fn save_app(&self, name: &str, app: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.execute(
            "INSERT INTO apps (name, app) VALUES (?1, ?2)
             ON CONFLICT(name) DO UPDATE SET app = excluded.app",
            params![name, app],
        )
        .map(|_| ())
        .map_err(sql)
    }

    pub(crate) fn delete_app(&self, name: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.execute("DELETE FROM apps WHERE name = ?1", [name])
            .map(|_| ())
            .map_err(sql)
    }

    /// An image a micro app was made of: the cleanup counts from here.
    pub(crate) fn used_image(&self, image: &str, at: i64) -> Result<(), StoreError> {
        note_image(&self.conn.lock().expect("sqlite"), image, at)
    }

    pub(crate) fn worker_meta(&self, key: &str, value: &str) -> Result<(), StoreError> {
        self.conn.lock().expect("sqlite").execute(
            "INSERT INTO meta(key,value) VALUES (?1,?2) ON CONFLICT(key) DO UPDATE SET value=excluded.value",
            params![key,value]).map_err(sql)?;
        Ok(())
    }

    /// Include paused, cron and waiting definitions. A malformed definition
    /// makes the whole query fail closed, without reading environment values.
    pub(crate) fn repeat_images(&self) -> Result<Vec<String>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let mut q = conn
            .prepare("SELECT DISTINCT json_extract(request,'$.image') FROM repeats")
            .map_err(sql)?;
        let images = q
            .query_map([], |r| r.get(0))
            .map_err(sql)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql)?;
        Ok(images)
    }

    pub(crate) fn meta(&self, key: &str) -> Result<Option<String>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.query_row("SELECT value FROM meta WHERE key = ?1", [key], |row| {
            row.get(0)
        })
        .optional()
        .map_err(sql)
    }

    /// The owner's authorization to run under a warning, when one was given
    /// and not withdrawn. A value that does not parse is no authorization.
    pub fn safety_consent(&self) -> Result<Option<crate::safety::Consent>, StoreError> {
        Ok(self
            .meta("safety_consent")?
            .and_then(|text| serde_json::from_str(&text).ok()))
    }

    /// Writes or, with None, withdraws the authorization.
    pub fn set_safety_consent(
        &self,
        consent: Option<&crate::safety::Consent>,
    ) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        match consent {
            Some(consent) => conn.execute(
                "INSERT INTO meta (key, value) VALUES ('safety_consent', ?1)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [serde_json::to_string(consent).unwrap_or_default()],
            ),
            None => conn.execute("DELETE FROM meta WHERE key = 'safety_consent'", []),
        }
        .map_err(sql)?;
        Ok(())
    }

    /// True while the machine runs managed containers and takes no job.
    pub fn managed_mode(&self) -> Result<bool, StoreError> {
        Ok(self.meta("mode")?.as_deref() == Some("managed"))
    }

    /// Changes the mode only while no job and no managed run is unfinished,
    /// in one statement. `Ok(false)`: the worker is busy and nothing changed.
    pub fn set_managed_mode(&self, managed: bool) -> Result<bool, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let changed = conn
            .execute(
                "INSERT INTO meta (key, value)
                 SELECT 'mode', ?1 WHERE NOT EXISTS (SELECT 1 FROM jobs WHERE ended_at IS NULL)
                 ON CONFLICT(key) DO UPDATE SET value = excluded.value",
                [if managed { "managed" } else { "jobs" }],
            )
            .map_err(sql)?;
        Ok(changed > 0)
    }

    // -- repeats (`src/repeat.rs`)

    /// Paused now: until someone resumes (`1`), or until a time (seconds
    /// since 1970) that has not come yet. A pause whose time passed is over
    /// by itself; nothing has to clear it.
    pub fn draining_at(&self, now: i64) -> Result<bool, StoreError> {
        Ok(match self.drain_value()?.as_deref() {
            Some("1") => true,
            Some(value) => value.parse::<i64>().is_ok_and(|until| until > now),
            None => false,
        })
    }

    pub fn draining(&self) -> Result<bool, StoreError> {
        self.draining_at(crate::status::now_unix())
    }

    /// When a pause for a while ends. None for a pause until someone
    /// resumes, and when there is no pause.
    pub fn paused_until(&self, now: i64) -> Result<Option<i64>, StoreError> {
        Ok(self
            .drain_value()?
            .filter(|value| value != "1")
            .and_then(|value| value.parse::<i64>().ok())
            .filter(|until| *until > now))
    }

    fn drain_value(&self) -> Result<Option<String>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.query_row("SELECT value FROM meta WHERE key = 'draining'", [], |row| {
            row.get(0)
        })
        .optional()
        .map_err(sql)
    }

    pub fn set_draining(&self, draining: bool) -> Result<(), StoreError> {
        self.write_drain(if draining { "1" } else { "0" })
    }

    /// A pause that ends by itself at `until`.
    pub fn pause_until(&self, until: i64) -> Result<(), StoreError> {
        self.write_drain(&until.to_string())
    }

    /// When the pause there is now began: `None` with no pause, and for one
    /// of a release before 0.4.8.
    pub fn paused_since(&self, now: i64) -> Result<Option<i64>, StoreError> {
        if !self.draining_at(now)? {
            return Ok(None);
        }
        let kept = self.meta("draining_since")?;
        Ok(kept.and_then(|at| at.parse().ok()).filter(|at| *at > 0))
    }

    fn write_drain(&self, value: &str) -> Result<(), StoreError> {
        // A pause made longer is the same pause.
        let now = crate::status::now_unix();
        if value == "0" {
            self.set_meta("draining_since", "0")?;
        } else if !self.draining_at(now)? {
            self.set_meta("draining_since", &now.to_string())?;
        }
        self.set_meta("draining", value)
    }

    fn set_meta(&self, key: &str, value: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.execute(
            "INSERT INTO meta (key, value) VALUES (?1, ?2)
             ON CONFLICT(key) DO UPDATE SET value = excluded.value",
            [key, value],
        )
        .map_err(sql)?;
        Ok(())
    }

    /// `Some(until)` when `ip` is banned at `now`. Expired rows are deleted.
    pub fn active_ban(&self, ip: &str, now: i64) -> Result<Option<i64>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let until: Option<i64> = conn
            .query_row("SELECT banned_until FROM bans WHERE ip = ?1", [ip], |row| {
                row.get(0)
            })
            .optional()
            .map_err(sql)?;
        match until {
            Some(until) if until > now => Ok(Some(until)),
            Some(_) => {
                conn.execute("DELETE FROM bans WHERE ip = ?1", [ip])
                    .map_err(sql)?;
                Ok(None)
            }
            None => Ok(None),
        }
    }

    /// Count one failed authentication. At `limit` the IP is banned and the counter resets.
    pub fn record_failure(
        &self,
        ip: &str,
        now: i64,
        limit: u32,
        ban_secs: i64,
    ) -> Result<Strike, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let current: i64 = conn
            .query_row(
                "SELECT failures FROM auth_failures WHERE ip = ?1",
                [ip],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql)?
            .unwrap_or(0);
        let next = current + 1;
        if next >= i64::from(limit) {
            let until = now.saturating_add(ban_secs);
            conn.execute(
                "INSERT INTO bans (ip, banned_until) VALUES (?1, ?2)
                 ON CONFLICT(ip) DO UPDATE SET banned_until = excluded.banned_until",
                params![ip, until],
            )
            .map_err(sql)?;
            conn.execute("DELETE FROM auth_failures WHERE ip = ?1", [ip])
                .map_err(sql)?;
            return Ok(Strike::Banned { until });
        }
        conn.execute(
            "INSERT INTO auth_failures (ip, failures) VALUES (?1, ?2)
             ON CONFLICT(ip) DO UPDATE SET failures = excluded.failures",
            params![ip, next],
        )
        .map_err(sql)?;
        Ok(Strike::Failed { count: next as u32 })
    }

    pub fn clear_failures(&self, ip: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.execute("DELETE FROM auth_failures WHERE ip = ?1", [ip])
            .map_err(sql)?;
        Ok(())
    }

    pub fn list_bans(&self, now: i64) -> Result<Vec<Ban>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.execute("DELETE FROM bans WHERE banned_until <= ?1", [now])
            .map_err(sql)?;
        let mut stmt = conn
            .prepare("SELECT ip, banned_until FROM bans ORDER BY ip")
            .map_err(sql)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(Ban {
                    ip: row.get(0)?,
                    banned_until: row.get(1)?,
                })
            })
            .map_err(sql)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql)?;
        Ok(rows)
    }

    pub fn lift_ban(&self, ip: &str) -> Result<bool, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let removed = conn
            .execute("DELETE FROM bans WHERE ip = ?1", [ip])
            .map_err(sql)?;
        conn.execute("DELETE FROM auth_failures WHERE ip = ?1", [ip])
            .map_err(sql)?;
        Ok(removed > 0)
    }
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Ban {
    pub ip: String,
    pub banned_until: i64,
}

#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Strike {
    Failed { count: u32 },
    Banned { until: i64 },
}

fn map_job(row: &rusqlite::Row<'_>) -> rusqlite::Result<JobRecord> {
    Ok(JobRecord {
        id: row.get(0)?,
        image: row.get(1)?,
        image_id: row.get("image_id")?,
        run_mark: row.get("run_mark")?,
        job_key: row.get(2)?,
        started_at: row.get(3)?,
        ended_at: row.get(4)?,
        exit_code: row.get(5)?,
        reason: row.get(6)?,
        callback_url: row.get(7)?,
        logs: row.get(8)?,
        oom_killed: row.get::<_, Option<i64>>(9)?.unwrap_or(0) != 0,
        cpu_ms: row.get::<_, Option<i64>>(10)?.map(|v| v.max(0) as u64),
        memory_peak: row.get::<_, Option<i64>>(11)?.map(|v| v.max(0) as u64),
        network_bytes: row.get::<_, Option<i64>>(12)?.map(|v| v.max(0) as u64),
        disk_bytes: row.get::<_, Option<i64>>(13)?.map(|v| v.max(0) as u64),
        pull: match (
            row.get::<_, Option<i64>>(14)?,
            row.get::<_, Option<i64>>(15)?,
        ) {
            (Some(done), Some(total)) => Some((done.max(0) as u64, total.max(0) as u64)),
            _ => None,
        },
    })
}

const MANAGED_COLUMNS: &str = "name, spec, secrets, enabled, held, start_requested, \
     stop_requested, failures, accounted_job, last_job, last_started_at, next_attempt_at, note";

fn map_managed(row: &rusqlite::Row<'_>) -> rusqlite::Result<ManagedRow> {
    Ok(ManagedRow {
        name: row.get(0)?,
        spec: row.get(1)?,
        secrets: row.get(2)?,
        enabled: row.get(3)?,
        held: row.get(4)?,
        start_requested: row.get(5)?,
        stop_requested: row.get(6)?,
        failures: row.get(7)?,
        accounted_job: row.get(8)?,
        last_job: row.get(9)?,
        last_started_at: row.get(10)?,
        next_attempt_at: row.get(11)?,
        note: row.get(12)?,
    })
}

fn map_slot_change(row: &rusqlite::Row<'_>) -> rusqlite::Result<crate::capacity::Change> {
    let bytes = |at: usize| {
        row.get::<_, Option<i64>>(at)
            .map(|v| v.map(|n| n.max(0) as u64))
    };
    Ok(crate::capacity::Change {
        revision: row.get(0)?,
        operation_id: row.get(1)?,
        at: row.get(2)?,
        previous: usize::from(row.get::<_, u16>(3)?),
        max_slots: usize::from(row.get::<_, u16>(4)?),
        previous_max_job_memory_bytes: bytes(5)?,
        max_job_memory_bytes: bytes(6)?,
        previous_min_free_memory_bytes: bytes(7)?,
        min_free_memory_bytes: bytes(8)?,
    })
}

fn sql(err: rusqlite::Error) -> StoreError {
    StoreError::Sql(err.to_string())
}

fn is_constraint(err: &rusqlite::Error) -> bool {
    matches!(
        err,
        rusqlite::Error::SqliteFailure(code, _)
            if code.code == rusqlite::ErrorCode::ConstraintViolation
    )
}

/// A job with this image started at `at`: its last use.
fn note_image(conn: &Connection, image: &str, at: i64) -> Result<(), StoreError> {
    conn.execute(
        "INSERT INTO images (image, last_used) VALUES (?1, ?2)
         ON CONFLICT(image) DO UPDATE SET last_used = MAX(last_used, ?2)",
        params![image, at],
    )
    .map_err(sql)?;
    Ok(())
}

/// What the daily pass over unused images did last.
#[derive(Debug, Clone, Copy, Default, PartialEq, Eq, serde::Serialize, serde::Deserialize)]
pub struct Cleanup {
    pub at: i64,
    pub images: u64,
    pub freed_bytes: u64,
}

#[cfg(test)]
mod tests;
