//! One SQLite file for job history. The Docker daemon remains the source of
//! truth for how many slots are taken.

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
    /// What the panel set, on top of the machine's own config.
    pub fn capacity_state(&self) -> Result<CapacityState, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        capacity_state(&conn)
    }

    /// At the start (0.4.9): the last word wins. A value the machine's config
    /// changed since the panel set its own goes back to the config's, and one
    /// above the local ceiling, or with remote edits off, does too. `base` is
    /// what the config says now (`capacity::Base`).
    pub fn settle_capacity(
        &self,
        ceiling: Option<usize>,
        base: &crate::capacity::Base,
    ) -> Result<(), StoreError> {
        let mut conn = self.conn.lock().expect("sqlite");
        let tx = conn.transaction().map_err(sql)?;
        const LAST: &str = "revision = (SELECT MAX(revision) FROM slot_changes)";
        tx.execute(
            &format!("UPDATE slot_changes SET active = 0 WHERE {LAST} AND max_slots > ?1"),
            [ceiling.unwrap_or(0) as i64],
        )
        .map_err(sql)?;
        if ceiling.is_none() {
            tx.execute(
                &format!(
                    "UPDATE slot_changes SET job_memory_set = 0, free_memory_set = 0 WHERE {LAST}"
                ),
                [],
            )
            .map_err(sql)?;
        }
        let kept: Option<Option<String>> = tx
            .query_row(
                &format!("SELECT base FROM slot_changes WHERE {LAST}"),
                [],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql)?;
        if let Some(kept) = kept {
            // None: a row from before 0.4.9, which knew no config to compare.
            let then = kept
                .and_then(|text| serde_json::from_str::<crate::capacity::Base>(&text).ok())
                .unwrap_or_else(|| base.clone());
            for (changed, column) in [
                (then.max_slots != base.max_slots, "active"),
                (then.job_memory != base.job_memory, "job_memory_set"),
                (then.free_memory != base.free_memory, "free_memory_set"),
            ] {
                if changed {
                    tx.execute(
                        &format!("UPDATE slot_changes SET {column} = 0 WHERE {LAST}"),
                        [],
                    )
                    .map_err(sql)?;
                }
            }
            tx.execute(
                &format!("UPDATE slot_changes SET base = ?1 WHERE {LAST}"),
                [serde_json::to_string(base).unwrap_or_default()],
            )
            .map_err(sql)?;
        }
        tx.commit().map_err(sql)
    }

    /// The memory values the panel set do not fit this machine any more.
    pub fn forget_capacity_memory(&self) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.execute(
            "UPDATE slot_changes SET job_memory_set = 0, free_memory_set = 0
             WHERE revision = (SELECT MAX(revision) FROM slot_changes)",
            [],
        )
        .map(|_| ())
        .map_err(sql)
    }

    pub fn slot_history(
        &self,
        limit: usize,
        operation: Option<&str>,
    ) -> Result<Vec<crate::capacity::Change>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {CHANGE_COLUMNS} FROM slot_changes
             WHERE (?1 IS NULL OR operation_id = ?1) ORDER BY revision DESC LIMIT ?2"
            ))
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![operation, limit as i64], map_slot_change)
            .map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    /// One edit from the panel, over `before`, the values in force. None: a
    /// newer edit is there, or this operation was used for another one.
    pub fn change_capacity(
        &self,
        request: &crate::capacity::Edit,
        before: &crate::capacity::Values,
        base: &crate::capacity::Base,
        now: i64,
    ) -> Result<Option<crate::capacity::Change>, StoreError> {
        let mut conn = self.conn.lock().expect("sqlite");
        let tx = conn
            .transaction_with_behavior(rusqlite::TransactionBehavior::Immediate)
            .map_err(sql)?;
        let prior = tx
            .query_row(
                &format!("SELECT {CHANGE_COLUMNS} FROM slot_changes WHERE operation_id = ?1"),
                [&request.operation_id],
                map_slot_change,
            )
            .optional()
            .map_err(sql)?;
        if let Some(prior) = prior {
            let same = |asked: Option<u64>, kept: Option<u64>| asked.is_none() || asked == kept;
            return Ok((prior.revision - 1 == request.revision
                && prior.max_slots == request.max_slots
                && same(request.max_job_memory_bytes, prior.max_job_memory_bytes)
                && same(request.min_free_memory_bytes, prior.min_free_memory_bytes))
            .then_some(prior));
        }
        let state = capacity_state(&tx)?;
        if state.revision != request.revision {
            return Ok(None);
        }
        let job_memory = request.max_job_memory_bytes.or(before.job_memory);
        let free_memory = request.min_free_memory_bytes.unwrap_or(before.free_memory);
        let change = crate::capacity::Change {
            revision: state.revision + 1,
            operation_id: request.operation_id.clone(),
            at: now,
            previous: before.max_slots,
            max_slots: request.max_slots,
            previous_max_job_memory_bytes: before.job_memory,
            max_job_memory_bytes: job_memory,
            previous_min_free_memory_bytes: Some(before.free_memory),
            min_free_memory_bytes: Some(free_memory),
        };
        // A value sent as it was is not the panel's: the config keeps it.
        let job_set = state.job_memory.is_some() || job_memory != before.job_memory;
        let free_set = state.free_memory.is_some() || free_memory != before.free_memory;
        let big = |v: u64| v.min(i64::MAX as u64) as i64;
        tx.execute(
            "INSERT INTO slot_changes (revision, operation_id, at, previous, max_slots,
               previous_job_memory, job_memory, job_memory_set,
               previous_free_memory, free_memory, free_memory_set, base)
             VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12)",
            params![
                change.revision,
                change.operation_id,
                change.at,
                change.previous as i64,
                change.max_slots as i64,
                before.job_memory.map(big),
                job_memory.map(big),
                job_set,
                big(before.free_memory),
                big(free_memory),
                free_set,
                serde_json::to_string(base).unwrap_or_default(),
            ],
        )
        .map_err(sql)?;
        tx.execute(
            "DELETE FROM slot_changes WHERE revision <= ?1",
            [change.revision - 200],
        )
        .map_err(sql)?;
        tx.commit().map_err(sql)?;
        Ok(Some(change))
    }

    /// What the runs of one task used since `since`: the same image, repeat
    /// and name (`label`).
    pub fn task_use(
        &self,
        image: &str,
        repeat: Option<&str>,
        label: Option<&str>,
        since: i64,
    ) -> Result<crate::capacity::Use, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.query_row(
            "SELECT COUNT(memory_peak), MAX(memory_peak), COALESCE(SUM(oom_killed), 0) FROM jobs
             WHERE image = ?1 AND repeat IS ?2 AND label IS ?3 AND ended_at >= ?4",
            params![image, repeat, label, since],
            |row| {
                Ok(crate::capacity::Use {
                    measured: row.get::<_, i64>(0)?.max(0) as u64,
                    peak: row.get::<_, Option<i64>>(1)?.map(|n| n.max(0) as u64),
                    oom: row.get::<_, i64>(2)?.max(0) as u64,
                })
            },
        )
        .map_err(sql)
    }

    /// Every task that ran since `since`, most runs first.
    pub fn tasks(&self, since: i64) -> Result<Vec<crate::capacity::Task>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let mut stmt = conn
            .prepare(
                "SELECT image, repeat, label, COUNT(*), COUNT(memory_peak), MAX(memory_peak),
                   COALESCE(SUM(oom_killed), 0),
                   MAX(CASE WHEN memory_named = 1 THEN memory_limit END),
                   MAX(CASE WHEN oom_killed = 1 AND COALESCE(memory_named, 0) = 0
                       THEN memory_limit END)
                 FROM jobs WHERE ended_at >= ?1 AND managed IS NULL
                 GROUP BY image, repeat, label ORDER BY 4 DESC, 1, 2, 3",
            )
            .map_err(sql)?;
        let bytes = |v: Option<i64>| v.map(|n| n.max(0) as u64);
        let rows = stmt
            .query_map([since], |row| {
                Ok(crate::capacity::Task {
                    image: row.get(0)?,
                    repeat_id: row.get(1)?,
                    label: row.get(2)?,
                    runs: row.get::<_, i64>(3)?.max(0) as u64,
                    used: crate::capacity::Use {
                        measured: row.get::<_, i64>(4)?.max(0) as u64,
                        peak: bytes(row.get(5)?),
                        oom: row.get::<_, i64>(6)?.max(0) as u64,
                    },
                    named: bytes(row.get(7)?),
                    oom_limit: bytes(row.get(8)?),
                    whole: false,
                })
            })
            .map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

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

    pub fn get(&self, id: &str) -> Result<Option<JobRecord>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.query_row("SELECT id, image, job_key, started_at, ended_at, exit_code, reason, callback_url, logs, oom_killed, cpu_ms, memory_peak, network_bytes, disk_bytes, pull_done, pull_total, image_id, run_mark FROM jobs WHERE id = ?1", [id], map_job)
            .optional()
            .map_err(sql)
    }

    /// The job that started last, for the local status page.
    pub fn last_job(&self) -> Result<Option<JobRecord>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.query_row(
            "SELECT id, image, job_key, started_at, ended_at, exit_code, reason, callback_url, logs, oom_killed, cpu_ms, memory_peak, network_bytes, disk_bytes, pull_done, pull_total, image_id, run_mark FROM jobs ORDER BY started_at DESC, rowid DESC LIMIT 1",
            [],
            map_job,
        )
        .optional()
        .map_err(sql)
    }

    pub fn get_by_key(&self, key: &str) -> Result<Option<JobRecord>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.query_row(
            "SELECT id, image, job_key, started_at, ended_at, exit_code, reason, callback_url, logs, oom_killed, cpu_ms, memory_peak, network_bytes, disk_bytes, pull_done, pull_total, image_id, run_mark FROM jobs WHERE job_key = ?1",
            [key],
            map_job,
        )
        .optional()
        .map_err(sql)
    }

    /// One statement, so the mode cannot change between the check and the
    /// row, whichever process changes it: a run of a managed container is
    /// written only in managed mode, and any other job only outside it.
    pub fn insert_running(&self, job: &NewJob) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let mode = if job.managed.is_some() {
            "managed"
        } else {
            "jobs"
        };
        let result = conn.execute(
            "INSERT INTO jobs (id, image, job_key, started_at, callback_url, managed, memory_limit, concurrency_key, repeat, label, memory_reserved, memory_named, run_mark, files)
             SELECT ?1, ?2, ?3, ?4, ?5, ?6, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15
             WHERE COALESCE((SELECT value FROM meta WHERE key = 'mode'), 'jobs') = ?7",
            params![
                job.id,
                job.image,
                job.job_key,
                job.started_at,
                job.callback_url,
                job.managed,
                mode,
                job.memory_limit,
                job.concurrency_key,
                job.repeat,
                job.label,
                job.memory_reserved,
                job.memory_named,
                job.run_mark,
                job.files
            ],
        );
        match result {
            Ok(0) => Err(StoreError::Mode),
            Ok(_) => {
                if let Some(robot) = &job.files {
                    conn.execute(
                        "INSERT INTO robot_files (name, last_used) VALUES (?1, ?2)
                         ON CONFLICT(name) DO UPDATE SET last_used = excluded.last_used",
                        params![robot, job.started_at],
                    )
                    .map_err(sql)?;
                }
                note_image(&conn, &job.image, job.started_at)
            }
            Err(err) if is_constraint(&err) && err.to_string().contains("job_key") => {
                Err(StoreError::Conflict)
            }
            Err(err) => Err(sql(err)),
        }
    }

    /// The memory kept for the jobs that have not ended, added up: what each
    /// may come to use, whatever it uses now. One whose task was measured
    /// (0.4.9) counts as that, or as what it already used when that is more,
    /// and never above its limit.
    pub fn committed_memory(&self) -> Result<u64, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.query_row(
            "SELECT COALESCE(SUM(CASE WHEN memory_reserved IS NULL THEN MAX(memory_limit, 0)
               ELSE MIN(memory_limit, MAX(memory_reserved, COALESCE(memory_peak, 0))) END), 0)
             FROM jobs WHERE ended_at IS NULL",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map(|sum| sum.max(0) as u64)
        .map_err(sql)
    }

    /// The robots that run now with their folder of files (1.1.0), and the
    /// job of each.
    pub fn files_in_use(&self) -> Result<Vec<(String, String)>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let mut rows = conn
            .prepare("SELECT files, id FROM jobs WHERE ended_at IS NULL AND files IS NOT NULL")
            .map_err(sql)?;
        let rows = rows
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(sql)?;
        rows.collect::<Result<_, _>>().map_err(sql)
    }

    /// The robot whose folder this job had, if it had one.
    pub fn files_of(&self, id: &str) -> Result<Option<String>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.query_row("SELECT files FROM jobs WHERE id = ?1", [id], |row| {
            row.get(0)
        })
        .optional()
        .map(Option::flatten)
        .map_err(sql)
    }

    /// When a job of each robot last started with its folder.
    pub fn files_used_at(&self) -> Result<std::collections::HashMap<String, i64>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let mut rows = conn
            .prepare("SELECT name, last_used FROM robot_files")
            .map_err(sql)?;
        let rows = rows
            .query_map([], |row| Ok((row.get(0)?, row.get(1)?)))
            .map_err(sql)?;
        rows.collect::<Result<_, _>>().map_err(sql)
    }

    pub fn forget_files(&self, robot: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.execute("DELETE FROM robot_files WHERE name = ?1", [robot])
            .map(|_| ())
            .map_err(sql)
    }

    /// The jobs that have not ended with this `concurrency_key`.
    pub fn unfinished_with_key(&self, key: &str) -> Result<u64, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.query_row(
            "SELECT COUNT(*) FROM jobs WHERE ended_at IS NULL AND concurrency_key = ?1",
            [key],
            |row| row.get::<_, i64>(0),
        )
        .map(|n| n.max(0) as u64)
        .map_err(sql)
    }

    /// Every job that has not ended, oldest first, with its `concurrency_key`.
    pub fn unfinished(&self) -> Result<Vec<Unfinished>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let mut stmt = conn
            .prepare(
                "SELECT id, image, job_key, started_at, ended_at, exit_code, reason, callback_url, logs, oom_killed, cpu_ms, memory_peak, network_bytes, disk_bytes, pull_done, pull_total, concurrency_key, repeat, label, image_id, run_mark
                 FROM jobs WHERE ended_at IS NULL ORDER BY started_at, rowid",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([], |row| {
                Ok(Unfinished {
                    job: map_job(row)?,
                    concurrency_key: row.get(16)?,
                    repeat: row.get(17)?,
                    label: row.get(18)?,
                })
            })
            .map_err(sql)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql)?;
        Ok(rows)
    }

    /// The jobs that ended last, newest first, with their `concurrency_key`,
    /// for `GET /v1/jobs?state=ended`: the same shape as `unfinished`.
    ///
    /// One at a time to `each`, and with no log (0.4.13): two thousand rows
    /// held at once, each with its last lines, were the service's peak.
    pub fn ended(&self, limit: usize, mut each: impl FnMut(&Unfinished)) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let mut stmt = conn
            .prepare(
                "SELECT id, image, job_key, started_at, ended_at, exit_code, reason, callback_url, NULL, oom_killed, cpu_ms, memory_peak, network_bytes, disk_bytes, pull_done, pull_total, concurrency_key, repeat, label, image_id, run_mark
                 FROM jobs WHERE ended_at IS NOT NULL ORDER BY ended_at DESC, rowid DESC LIMIT ?1",
            )
            .map_err(sql)?;
        let mut rows = stmt.query([limit as i64]).map_err(sql)?;
        while let Some(row) = rows.next().map_err(sql)? {
            each(&Unfinished {
                job: map_job(row).map_err(sql)?,
                concurrency_key: row.get(16).map_err(sql)?,
                repeat: row.get(17).map_err(sql)?,
                label: row.get(18).map_err(sql)?,
            });
        }
        Ok(())
    }

    /// How many ended jobs the history holds, by `reason`.
    pub fn ended_by_reason(&self) -> Result<Vec<(String, u64)>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let mut stmt = conn
            .prepare(
                "SELECT reason, COUNT(*) FROM jobs WHERE ended_at IS NOT NULL AND reason IS NOT NULL
                 GROUP BY reason ORDER BY reason",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get::<_, String>(0)?,
                    row.get::<_, i64>(1)?.max(0) as u64,
                ))
            })
            .map_err(sql)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql)?;
        Ok(rows)
    }

    /// A start that never produced a running container. Holds `job_key` so a retry
    /// sees this row instead of launching again.
    pub fn insert_terminal(
        &self,
        job: &NewJob,
        reason: &str,
        exit_code: Option<i64>,
    ) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let result = conn.execute(
            "INSERT INTO jobs (id, image, job_key, started_at, ended_at, exit_code, reason, callback_url, label, run_mark)
             VALUES (?1, ?2, ?3, ?4, ?4, ?5, ?6, ?7, ?8, ?9)",
            params![job.id, job.image, job.job_key, job.started_at, exit_code, reason, job.callback_url, job.label, job.run_mark],
        );
        match result {
            Ok(_) => Ok(()),
            Err(err) if is_constraint(&err) => Err(StoreError::Conflict),
            Err(err) => Err(sql(err)),
        }
    }

    /// Returns the row only when this call is the one that finished it.
    pub fn finish(
        &self,
        id: &str,
        ended_at: i64,
        exit_code: Option<i64>,
        reason: &str,
        logs: &str,
    ) -> Result<Option<JobRecord>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let changed = conn
            .execute(
                "UPDATE jobs SET ended_at = ?1, exit_code = ?2, reason = ?3, logs = ?4,
                 callback_state = CASE WHEN callback_url IS NOT NULL THEN 'pending' END
                 WHERE id = ?5 AND ended_at IS NULL",
                params![ended_at, exit_code, reason, logs, id],
            )
            .map_err(sql)?;
        if changed == 0 {
            return Ok(None);
        }
        conn.query_row(
            "SELECT id, image, job_key, started_at, ended_at, exit_code, reason, callback_url, logs, oom_killed, cpu_ms, memory_peak, network_bytes, disk_bytes, pull_done, pull_total, image_id, run_mark FROM jobs WHERE id = ?1",
            [id],
            map_job,
        )
        .optional()
        .map_err(sql)
    }

    /// Latest run remains in history after its repeat is removed: a retried
    /// cancellation must also finish stopping that same run.
    pub fn repeat_last_job(&self, id: &str) -> Result<Option<String>, StoreError> {
        self.conn.lock().expect("sqlite").query_row(
            "SELECT id FROM jobs WHERE repeat = ?1 ORDER BY started_at DESC, rowid DESC LIMIT 1",
            [id], |row| row.get(0)).optional().map_err(sql)
    }

    pub fn set_image_id(&self, id: &str, image_id: &str) -> Result<(), StoreError> {
        self.conn
            .lock()
            .expect("sqlite")
            .execute(
                "UPDATE jobs SET image_id = ?2 WHERE id = ?1",
                params![id, image_id],
            )
            .map_err(sql)?;
        Ok(())
    }

    /// `delivered` once the callback was answered with 2xx, `failed` when
    /// the worker gave up. Only a row still `pending` changes.
    pub fn set_callback_state(&self, id: &str, state: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.execute(
            "UPDATE jobs SET callback_state = ?1 WHERE id = ?2 AND callback_state = 'pending'",
            params![state, id],
        )
        .map_err(sql)?;
        Ok(())
    }

    /// Callbacks not answered yet, of jobs that ended in `[from, until]`.
    pub fn pending_callbacks(&self, from: i64, until: i64) -> Result<Vec<JobRecord>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let mut stmt = conn
            .prepare(
                "SELECT id, image, job_key, started_at, ended_at, exit_code, reason, callback_url, logs, oom_killed, cpu_ms, memory_peak, network_bytes, disk_bytes, pull_done, pull_total, image_id, run_mark
                 FROM jobs WHERE callback_state = 'pending' AND ended_at BETWEEN ?1 AND ?2",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([from, until], map_job)
            .map_err(sql)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql)?;
        Ok(rows)
    }

    /// Gives up on callbacks of jobs that ended before `cutoff`.
    pub fn expire_callbacks(&self, cutoff: i64) -> Result<usize, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.execute(
            "UPDATE jobs SET callback_state = 'failed'
             WHERE callback_state = 'pending' AND ended_at < ?1",
            [cutoff],
        )
        .map_err(sql)
    }

    /// For the status page: interrupted jobs in the history, how many of
    /// them nobody was told about, and callbacks waiting and given up.
    pub fn delivery(&self) -> Result<Delivery, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let count = |sql_text: &str| -> Result<u64, StoreError> {
            conn.query_row(sql_text, [], |row| row.get::<_, i64>(0))
                .map(|n| n.max(0) as u64)
                .map_err(sql)
        };
        Ok(Delivery {
            interrupted: count("SELECT COUNT(*) FROM jobs WHERE reason = 'interrupted'")?,
            interrupted_unnotified: count(
                "SELECT COUNT(*) FROM jobs WHERE reason = 'interrupted'
                 AND callback_state IN ('pending', 'failed')",
            )?,
            pending: count("SELECT COUNT(*) FROM jobs WHERE callback_state = 'pending'")?,
            failed: count("SELECT COUNT(*) FROM jobs WHERE callback_state = 'failed'")?,
        })
    }

    /// The newest job of each image that starts with `prefix`, by the
    /// image in lowercase: Windows' file names ignore case.
    pub fn last_of_images(&self, prefix: &str) -> Result<HashMap<String, LastRun>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let mut stmt = conn
            .prepare(
                "SELECT image, id, started_at, ended_at, exit_code, reason, MAX(rowid) AS newest
                 FROM jobs WHERE substr(image, 1, ?2) = ?1 GROUP BY image ORDER BY newest",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map(params![prefix, prefix.chars().count() as i64], |row| {
                Ok((
                    row.get::<_, String>(0)?.to_lowercase(),
                    LastRun {
                        id: row.get(1)?,
                        started_at: row.get(2)?,
                        ended_at: row.get(3)?,
                        exit_code: row.get(4)?,
                        reason: row.get(5)?,
                    },
                ))
            })
            .map_err(sql)?
            .collect::<Result<HashMap<_, _>, _>>()
            .map_err(sql)?;
        Ok(rows)
    }

    /// The images of the jobs that have not ended, each once.
    pub fn running_images(&self) -> Result<Vec<String>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let mut stmt = conn
            .prepare("SELECT DISTINCT image FROM jobs WHERE ended_at IS NULL")
            .map_err(sql)?;
        let rows = stmt
            .query_map([], |row| row.get(0))
            .map_err(sql)?
            .collect::<Result<Vec<String>, _>>()
            .map_err(sql)?;
        Ok(rows)
    }

    pub fn running_ids(&self) -> Result<Vec<String>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let mut stmt = conn
            .prepare("SELECT id FROM jobs WHERE ended_at IS NULL")
            .map_err(sql)?;
        let rows = stmt
            .query_map([], |row| row.get(0))
            .map_err(sql)?
            .collect::<Result<Vec<String>, _>>()
            .map_err(sql)?;
        Ok(rows)
    }

    /// The jobs whose image is downloading: id, bytes so far, size known so far.
    pub fn pulling(&self) -> Result<Vec<(String, u64, u64)>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let mut stmt = conn
            .prepare(
                "SELECT id, pull_done, pull_total FROM jobs \
                 WHERE ended_at IS NULL AND pull_total IS NOT NULL ORDER BY id",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([], |row| {
                Ok((
                    row.get(0)?,
                    row.get::<_, i64>(1)?.max(0) as u64,
                    row.get::<_, i64>(2)?.max(0) as u64,
                ))
            })
            .map_err(sql)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql)?;
        Ok(rows)
    }

    /// Finished rows whose end time is strictly before `cutoff_unix`. Running rows stay.
    pub fn purge_finished_before(&self, cutoff_unix: i64) -> Result<usize, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let n = conn
            .execute(
                "DELETE FROM jobs WHERE ended_at IS NOT NULL AND ended_at < ?1",
                [cutoff_unix],
            )
            .map_err(sql)?;
        Ok(n)
    }

    /// The jobs that started last, newest first.
    pub fn recent(&self, limit: usize) -> Result<Vec<JobRecord>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let mut stmt = conn
            .prepare(
                "SELECT id, image, job_key, started_at, ended_at, exit_code, reason, callback_url, logs, oom_killed, cpu_ms, memory_peak, network_bytes, disk_bytes, pull_done, pull_total, image_id, run_mark
                 FROM jobs ORDER BY started_at DESC, rowid DESC LIMIT ?1",
            )
            .map_err(sql)?;
        let rows = stmt
            .query_map([limit as i64], map_job)
            .map_err(sql)?
            .collect::<Result<Vec<_>, _>>()
            .map_err(sql)?;
        Ok(rows)
    }

    /// The ceiling of the history: finished rows beyond the newest `keep`
    /// go, whatever `history_days` says. Running rows stay.
    pub fn purge_beyond(&self, keep: usize) -> Result<usize, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.execute(
            "DELETE FROM jobs WHERE ended_at IS NOT NULL AND id NOT IN (
                 SELECT id FROM jobs WHERE ended_at IS NOT NULL
                 ORDER BY started_at DESC, rowid DESC LIMIT ?1)",
            [keep as i64],
        )
        .map_err(sql)
    }

    pub fn counts(&self) -> Result<JobCounts, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let started: i64 = conn
            .query_row("SELECT COUNT(*) FROM jobs", [], |row| row.get(0))
            .map_err(sql)?;
        let finished: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE ended_at IS NOT NULL",
                [],
                |row| row.get(0),
            )
            .map_err(sql)?;
        let timeouts: i64 = conn
            .query_row(
                "SELECT COUNT(*) FROM jobs WHERE reason = ?1",
                [REASON_TIMEOUT],
                |row| row.get(0),
            )
            .map_err(sql)?;
        Ok(JobCounts {
            started: started.max(0) as u64,
            finished: finished.max(0) as u64,
            timeouts: timeouts.max(0) as u64,
        })
    }

    pub fn images(&self) -> Result<Vec<String>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let mut stmt = conn
            .prepare("SELECT DISTINCT image FROM jobs WHERE reason IS NULL OR reason != ?1")
            .map_err(sql)?;
        let rows = stmt
            .query_map([REASON_START_FAILED], |row| row.get(0))
            .map_err(sql)?
            .collect::<Result<Vec<String>, _>>()
            .map_err(sql)?;
        Ok(rows)
    }

    /// Marks a job as killed for memory. Before `finish`, so the row the
    /// callback is built from already says so.
    pub fn mark_oom(&self, id: &str) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.execute("UPDATE jobs SET oom_killed = 1 WHERE id = ?1", [id])
            .map_err(sql)?;
        Ok(())
    }

    /// What a job used, from its readings. Before `finish` or after it.
    pub fn set_usage(
        &self,
        id: &str,
        cpu_ms: Option<u64>,
        memory_peak: Option<u64>,
        network_bytes: Option<u64>,
    ) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let big = |v: Option<u64>| v.map(|v| v.min(i64::MAX as u64) as i64);
        conn.execute(
            "UPDATE jobs SET cpu_ms = ?2, memory_peak = ?3, network_bytes = ?4 WHERE id = ?1",
            params![id, big(cpu_ms), big(memory_peak), big(network_bytes)],
        )
        .map_err(sql)?;
        Ok(())
    }

    /// What a job wrote to its container's disk, read once at its end.
    pub fn set_disk(&self, id: &str, bytes: u64) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.execute(
            "UPDATE jobs SET disk_bytes = ?2 WHERE id = ?1",
            params![id, bytes.min(i64::MAX as u64) as i64],
        )
        .map_err(sql)?;
        Ok(())
    }

    /// How far a job's image download is; None when it is over.
    pub fn set_pull(&self, id: &str, pull: Option<(u64, u64)>) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let big = |v: u64| v.min(i64::MAX as u64) as i64;
        conn.execute(
            "UPDATE jobs SET pull_done = ?2, pull_total = ?3 WHERE id = ?1",
            params![id, pull.map(|p| big(p.0)), pull.map(|p| big(p.1))],
        )
        .map_err(sql)?;
        Ok(())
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

    pub fn insert_repeat(&self, row: &RepeatRow) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.execute(
            &format!("INSERT INTO repeats ({REPEAT_COLUMNS}) VALUES (?1, ?2, ?3, ?4, ?5, ?6, ?7, ?8, ?9, ?10, ?11, ?12, ?13, ?14, ?15, ?16)"),
            params![
                row.id,
                row.job_key,
                row.request,
                row.plan,
                row.created_at,
                row.runs,
                row.failures,
                row.last_job,
                row.accounted_job,
                row.next_at,
                row.note,
                row.lent_to,
                row.may_yield as i64,
                row.env_revision,
                row.env_edit_id,row.paused_until
            ],
        )
        .map(|_| ())
        .map_err(|err| {
            if is_constraint(&err) {
                StoreError::Conflict
            } else {
                sql(err)
            }
        })
    }

    pub fn repeats(&self) -> Result<Vec<RepeatRow>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {REPEAT_COLUMNS} FROM repeats ORDER BY created_at, rowid"
            ))
            .map_err(sql)?;
        let rows = stmt.query_map([], map_repeat).map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    /// How many runs of a repeat started at `since` or later (0.3.0:
    /// `runs_today`, from the local midnight).
    pub fn repeat_runs_since(&self, id: &str, since: i64) -> Result<i64, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.query_row(
            "SELECT COUNT(*) FROM jobs WHERE repeat = ?1 AND started_at >= ?2",
            rusqlite::params![id, since],
            |row| row.get(0),
        )
        .map_err(sql)
    }

    pub fn repeat(&self, id: &str) -> Result<Option<RepeatRow>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.query_row(
            &format!("SELECT {REPEAT_COLUMNS} FROM repeats WHERE id = ?1"),
            [id],
            map_repeat,
        )
        .optional()
        .map_err(sql)
    }

    /// Only the request and edit metadata change; scheduler bookkeeping is
    /// preserved. SQLite's single UPDATE is the compare-and-swap boundary.
    pub fn edit_repeat_env(
        &self,
        id: &str,
        revision: i64,
        request: &str,
        edit_id: &str,
    ) -> Result<bool, StoreError> {
        self.conn.lock().expect("sqlite").execute(
            "UPDATE repeats SET request = ?3, env_revision = env_revision + 1, env_edit_id = ?4 WHERE id = ?1 AND env_revision = ?2",
            params![id, revision, request, edit_id]).map(|n| n == 1).map_err(sql)
    }

    pub(crate) fn configure_repeat(
        &self,
        row: &RepeatRow,
        reset: bool,
    ) -> Result<bool, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.execute(
            "UPDATE repeats SET request=?3, plan=?4, paused_until=?5, next_at=?6,
        may_yield=CASE WHEN ?7 THEN 0 ELSE may_yield END, note=CASE WHEN ?7 THEN NULL ELSE note END,
        env_revision=env_revision+1, env_edit_id=NULL WHERE id=?1 AND env_revision=?2",
            params![
                row.id,
                row.env_revision,
                row.request,
                row.plan,
                row.paused_until,
                row.next_at,
                reset
            ],
        )
        .map(|n| n == 1)
        .map_err(sql)
    }

    // Read only indexed execution fields, never stored logs or request bodies.
    pub(crate) fn automation_history(
        &self,
        id: &str,
        now: i64,
        detail: bool,
    ) -> Result<serde_json::Value, StoreError> {
        use serde_json::json;
        let conn = self.conn.lock().expect("sqlite");
        let mut q=conn.prepare("SELECT id,started_at,ended_at,exit_code,reason FROM jobs WHERE repeat=?1 ORDER BY started_at DESC,rowid DESC").map_err(sql)?;
        let mut rows = q.query([id]).map_err(sql)?;
        let mut recent = Vec::new();
        let (mut runs, mut finished, mut successes, mut streak, mut total) = (0, 0, 0, 0, 0i64);
        let mut last = None;
        let mut last_failure = None;
        while let Some(row) = rows.next().map_err(sql)? {
            let start: i64 = row.get(1).map_err(sql)?;
            let end: Option<i64> = row.get(2).map_err(sql)?;
            let exit: Option<i64> = row.get(3).map_err(sql)?;
            let reason: Option<String> = row.get(4).map_err(sql)?;
            if detail && recent.len() < 20 {
                recent.push(json!({"id":row.get::<_,String>(0).map_err(sql)?,"started_at":start,"ended_at":end,"exit_code":exit,"reason":reason}));
            }
            let today = start >= now - 86400;
            if today {
                runs += 1;
            }
            if let Some(at) = end {
                let ok = exit == Some(0) && reason.as_deref() == Some(crate::REASON_EXITED);
                if reason.as_deref() == Some(crate::REASON_LAUNCHER) {
                    continue;
                }
                if !ok && last_failure.is_none() {
                    last_failure = Some(at);
                }
                if last.is_none() {
                    if ok {
                        last = Some(at);
                    } else {
                        streak += 1;
                    }
                }
                if today {
                    finished += 1;
                    successes += i32::from(ok);
                    total += at - start;
                }
            }
            if !today && last.is_some() && (!detail || recent.len() == 20) {
                break;
            }
        }
        let mut stats = json!({"runs_24h":runs,"finished_24h":finished,"successes_24h":successes,"success_pct":(finished>0).then(||100.0*f64::from(successes)/f64::from(finished)),"average_secs":total.checked_div(i64::from(finished)),"last_success":last,"last_failure":last_failure,"consecutive_failures":streak});
        if detail {
            stats["recent"] = json!(recent);
        }
        Ok(stats)
    }
    pub fn repeat_by_key(&self, key: &str) -> Result<Option<RepeatRow>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.query_row(
            &format!("SELECT {REPEAT_COLUMNS} FROM repeats WHERE job_key = ?1"),
            [key],
            map_repeat,
        )
        .optional()
        .map_err(sql)
    }

    pub fn repeat_count(&self) -> Result<usize, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.query_row("SELECT COUNT(*) FROM repeats", [], |row| {
            row.get::<_, i64>(0)
        })
        .map(|n| n.max(0) as usize)
        .map_err(sql)
    }

    /// The repeats with a schedule (`cron`, 0.3.1): they take no slot until
    /// they are due, so the limit of one per slot is not theirs.
    pub fn repeats_scheduled(&self) -> Result<usize, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.query_row(
            "SELECT COUNT(*) FROM repeats WHERE json_extract(plan, '$.cron') IS NOT NULL",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map(|n| n.max(0) as usize)
        .map_err(sql)
    }

    /// The repeats whose next start is due, that have no run and whose
    /// turn no job holds: each is owed the next free slot, before any
    /// push. While pushes are refused (`demand`), one that may give its
    /// turn does not count: it is `yielding`.
    pub fn repeats_waiting(&self, now: i64, demand: bool) -> Result<usize, StoreError> {
        self.count_repeats(
            "r.paused_until <= ?1 AND r.next_at <= ?1 AND NOT EXISTS
               (SELECT 1 FROM jobs j WHERE j.id = r.last_job AND j.ended_at IS NULL)
             AND NOT EXISTS
               (SELECT 1 FROM jobs j WHERE j.id = r.lent_to AND j.ended_at IS NULL)
             AND NOT (?2 AND r.may_yield = 1 AND r.lent_to IS NULL)",
            now,
            demand,
        )
    }

    /// The repeats giving their turn now: due, no run, `may_yield`, not
    /// lent, while pushes are refused.
    pub fn repeats_yielding(&self, now: i64, demand: bool) -> Result<usize, StoreError> {
        self.count_repeats(YIELDING, now, demand)
    }

    /// The repeats whose turn a job holds now.
    pub fn repeats_lent(&self) -> Result<usize, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.query_row(
            "SELECT COUNT(*) FROM repeats r WHERE EXISTS
               (SELECT 1 FROM jobs j WHERE j.id = r.lent_to AND j.ended_at IS NULL)",
            [],
            |row| row.get::<_, i64>(0),
        )
        .map(|n| n.max(0) as usize)
        .map_err(sql)
    }

    fn count_repeats(&self, filter: &str, now: i64, demand: bool) -> Result<usize, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.query_row(
            &format!("SELECT COUNT(*) FROM repeats r WHERE {filter}"),
            params![now, demand as i64],
            |row| row.get::<_, i64>(0),
        )
        .map(|n| n.max(0) as usize)
        .map_err(sql)
    }

    /// The repeat that has given its turn the longest, to lend it to `job`.
    pub fn lend_repeat(&self, now: i64, job: &str) -> Result<Option<String>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let id: Option<String> = conn
            .query_row(
                &format!(
                    "SELECT r.id FROM repeats r WHERE {YIELDING} ORDER BY r.next_at, r.rowid LIMIT 1"
                ),
                params![now, 1i64],
                |row| row.get(0),
            )
            .optional()
            .map_err(sql)?;
        if let Some(id) = &id {
            conn.execute(
                "UPDATE repeats SET lent_to = ?2, note = NULL WHERE id = ?1",
                params![id, job],
            )
            .map_err(sql)?;
        }
        Ok(id)
    }

    /// The job that held its turn ended: owed the next slot, and it runs
    /// once before it may give its turn again.
    pub fn repeat_returned(&self, id: &str, now: i64) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.execute(
            "UPDATE repeats SET lent_to = NULL, may_yield = 0, next_at = MIN(next_at, ?2) WHERE id = ?1",
            params![id, now],
        )
        .map(|_| ())
        .map_err(sql)
    }

    /// `POST /v1/repeats/{id}/run`: due now, owed the next slot, its last
    /// run counted as it is, and no giving of its turn before it runs.
    pub fn repeat_run_now(&self, id: &str, now: i64) -> Result<bool, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.execute(
            "UPDATE repeats SET next_at = ?2, may_yield = 0, lent_to = NULL, note = NULL,
               accounted_job = last_job WHERE id = ?1",
            params![id, now],
        )
        .map(|n| n > 0)
        .map_err(sql)
    }

    /// A run of the repeat started: counted, and not due again before its
    /// end is.
    pub fn repeat_started(&self, id: &str, job: &str, next_at: i64) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.execute(
            "UPDATE repeats SET last_job = ?2, runs = runs + 1, next_at = ?3, note = NULL,
               lent_to = NULL, may_yield = 0 WHERE id = ?1",
            params![id, job, next_at],
        )
        .map(|_| ())
        .map_err(sql)
    }

    /// The end of `job` counted: the failures in a row, the next start, and
    /// whether it may give its turn then.
    pub fn repeat_accounted(
        &self,
        id: &str,
        job: &str,
        failures: i64,
        next_at: i64,
        may_yield: bool,
    ) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.execute(
            "UPDATE repeats SET accounted_job = ?2, failures = ?3, next_at = ?4, may_yield = ?5 WHERE id = ?1",
            params![id, job, failures, next_at, may_yield as i64],
        )
        .map(|_| ())
        .map_err(sql)
    }

    /// A start that did not happen: why, and, for one that cannot happen
    /// soon, the failures in a row and when to try again.
    pub fn repeat_deferred(
        &self,
        id: &str,
        note: &str,
        retry: Option<(i64, i64)>,
    ) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        match retry {
            None => conn.execute(
                "UPDATE repeats SET note = ?2 WHERE id = ?1",
                params![id, note],
            ),
            Some((failures, next_at)) => conn.execute(
                "UPDATE repeats SET note = ?2, failures = ?3, next_at = ?4 WHERE id = ?1",
                params![id, note, failures, next_at],
            ),
        }
        .map(|_| ())
        .map_err(sql)
    }

    /// Stops a repeat: its row, and with it the request it kept, go. With
    /// `secure_delete` the page is zeroed, and the checkpoint empties the
    /// WAL that still held the request (#116).
    pub fn delete_repeat(&self, id: &str) -> Result<bool, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let gone = conn
            .execute("DELETE FROM repeats WHERE id = ?1", [id])
            .map(|n| n > 0)
            .map_err(sql)?;
        if gone {
            if let Err(err) = conn.query_row("PRAGMA wal_checkpoint(TRUNCATE)", [], |_| Ok(())) {
                tracing::warn!(error = %err, "checkpoint after a repeat was stopped");
            }
        }
        Ok(gone)
    }

    pub fn managed_rows(&self) -> Result<Vec<ManagedRow>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let mut stmt = conn
            .prepare(&format!(
                "SELECT {MANAGED_COLUMNS} FROM managed ORDER BY name"
            ))
            .map_err(sql)?;
        let rows = stmt.query_map([], map_managed).map_err(sql)?;
        rows.collect::<Result<Vec<_>, _>>().map_err(sql)
    }

    pub fn managed_row(&self, name: &str) -> Result<Option<ManagedRow>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.query_row(
            &format!("SELECT {MANAGED_COLUMNS} FROM managed WHERE name = ?1"),
            [name],
            map_managed,
        )
        .optional()
        .map_err(sql)
    }

    /// Writes the definition. A new one starts with no history; an edited
    /// one keeps its secrets unless given, and gets a fresh count: what
    /// failed before may be what the edit fixed.
    pub fn save_managed(
        &self,
        name: &str,
        spec: &str,
        secrets: &str,
        enabled: bool,
    ) -> Result<(), StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.execute(
            "INSERT INTO managed (name, spec, secrets, enabled) VALUES (?1, ?2, ?3, ?4)
             ON CONFLICT(name) DO UPDATE SET spec = excluded.spec, secrets = excluded.secrets,
                 enabled = excluded.enabled, failures = 0, next_attempt_at = 0, note = NULL,
                 start_requested = CASE WHEN excluded.enabled = 1 THEN start_requested ELSE 0 END",
            params![name, spec, secrets, enabled],
        )
        .map_err(sql)?;
        Ok(())
    }

    /// Removes a definition that has no unfinished run. `Ok(false)`: it
    /// runs, or there is no such definition.
    pub fn delete_managed(&self, name: &str) -> Result<bool, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let removed = conn
            .execute(
                "DELETE FROM managed WHERE name = ?1 AND NOT EXISTS
                 (SELECT 1 FROM jobs WHERE managed = ?1 AND ended_at IS NULL)",
                [name],
            )
            .map_err(sql)?;
        Ok(removed > 0)
    }

    /// Some columns of a definition's state. `assignments` is this
    /// program's own text, never input.
    fn set_managed(
        &self,
        name: &str,
        assignments: &str,
        values: &[&dyn rusqlite::ToSql],
    ) -> Result<bool, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        let mut all: Vec<&dyn rusqlite::ToSql> = values.to_vec();
        all.push(&name);
        let changed = conn
            .execute(
                &format!(
                    "UPDATE managed SET {assignments} WHERE name = ?{}",
                    all.len()
                ),
                all.as_slice(),
            )
            .map_err(sql)?;
        Ok(changed > 0)
    }

    /// Enabling is a fresh start: the hold and the failure count go.
    /// Disabling drops a start that was asked for and not made.
    pub fn set_managed_enabled(&self, name: &str, enabled: bool) -> Result<bool, StoreError> {
        if enabled {
            self.set_managed(
                name,
                "enabled = 1, held = 0, failures = 0, next_attempt_at = 0, note = NULL",
                &[],
            )
        } else {
            self.set_managed(name, "enabled = 0, start_requested = 0", &[])
        }
    }

    /// A person asked for a start: the hold and the backoff go.
    pub fn request_managed_start(&self, name: &str) -> Result<bool, StoreError> {
        self.set_managed(
            name,
            "start_requested = 1, stop_requested = 0, held = 0, failures = 0, next_attempt_at = 0",
            &[],
        )
    }

    /// A person asked for a stop: held from now, whether or not it runs.
    pub fn request_managed_stop(&self, name: &str) -> Result<bool, StoreError> {
        self.set_managed(
            name,
            "stop_requested = 1, start_requested = 0, held = 1",
            &[],
        )
    }

    pub fn clear_managed_stop(&self, name: &str) -> Result<bool, StoreError> {
        self.set_managed(name, "stop_requested = 0", &[])
    }

    pub fn clear_managed_start(&self, name: &str) -> Result<bool, StoreError> {
        self.set_managed(name, "start_requested = 0", &[])
    }

    pub fn set_managed_secrets(&self, name: &str, secrets: &str) -> Result<bool, StoreError> {
        self.set_managed(
            name,
            "secrets = ?1, next_attempt_at = 0, note = NULL",
            &[&secrets],
        )
    }

    /// A run was started.
    pub fn note_managed_started(&self, name: &str, job: &str, at: i64) -> Result<bool, StoreError> {
        self.set_managed(
            name,
            "last_job = ?1, last_started_at = ?2, start_requested = 0, held = 0, note = NULL",
            &[&job, &at],
        )
    }

    /// A run's end was counted: the failures in a row and when the next
    /// automatic start may be.
    pub fn note_managed_ended(
        &self,
        name: &str,
        job: &str,
        failures: i64,
        next_attempt_at: i64,
    ) -> Result<bool, StoreError> {
        self.set_managed(
            name,
            "accounted_job = ?1, failures = ?2, next_attempt_at = ?3",
            &[&job, &failures, &next_attempt_at],
        )
    }

    /// A start that did not happen: why, and when to try again.
    pub fn note_managed_deferred(
        &self,
        name: &str,
        note: &str,
        next_attempt_at: i64,
    ) -> Result<bool, StoreError> {
        self.set_managed(
            name,
            "note = ?1, next_attempt_at = ?2",
            &[&note, &next_attempt_at],
        )
    }

    /// The unfinished run of a definition, when there is one.
    pub fn managed_running(&self, name: &str) -> Result<Option<String>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.query_row(
            "SELECT id FROM jobs WHERE managed = ?1 AND ended_at IS NULL LIMIT 1",
            [name],
            |row| row.get(0),
        )
        .optional()
        .map_err(sql)
    }

    /// The run of a definition that started last, while the history has it.
    pub fn managed_last(&self, name: &str) -> Result<Option<JobRecord>, StoreError> {
        let conn = self.conn.lock().expect("sqlite");
        conn.query_row(
            "SELECT id, image, job_key, started_at, ended_at, exit_code, reason, callback_url, logs, oom_killed, cpu_ms, memory_peak, network_bytes, disk_bytes, pull_done, pull_total, image_id, run_mark
             FROM jobs WHERE managed = ?1 ORDER BY started_at DESC, rowid DESC LIMIT 1",
            [name],
            map_job,
        )
        .optional()
        .map_err(sql)
    }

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
mod tests {
    use super::*;
    use crate::{REASON_EXITED, REASON_LAUNCHER, REASON_START_FAILED};
    use std::sync::atomic::{AtomicU64, Ordering};

    fn temp_store() -> Store {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let path =
            std::env::temp_dir().join(format!("shutup-and-run-store-{n}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&path);
        std::fs::create_dir_all(&path).unwrap();
        Store::open(&path.join("jobs.sqlite")).unwrap()
    }

    #[test]
    fn image_identity_migration_preserves_history_and_survives_reopen() {
        let store = temp_store();
        store
            .insert_running(&job("old", Some("stable-key"), 10))
            .unwrap();
        store
            .finish("old", 20, Some(0), REASON_EXITED, "original logs")
            .unwrap();
        let path = {
            let conn = store.conn.lock().unwrap();
            conn.execute("ALTER TABLE jobs DROP COLUMN image_id", [])
                .unwrap();
            conn.path().unwrap().to_string()
        };
        drop(store);
        let store = Store::open(Path::new(&path)).unwrap();
        let before = store.get_by_key("stable-key").unwrap().unwrap();
        assert!(before.image_id.is_none());
        assert_eq!(before.logs.as_deref(), Some("original logs"));
        let digest = format!("sha256:{}", "b".repeat(64));
        store.set_image_id("old", &digest).unwrap();
        drop(store);
        let store = Store::open(Path::new(&path)).unwrap();
        let after = store.get("old").unwrap().unwrap();
        assert_eq!(after.image_id.as_deref(), Some(digest.as_str()));
        assert_eq!(after.exit_code, before.exit_code);
        assert_eq!(after.logs, before.logs);
    }

    /// #116: the history's three files are 600 from the first start, and a
    /// stopped repeat's request (its env) is gone from all of them.
    #[cfg(unix)]
    #[test]
    fn the_history_is_private_and_a_stopped_repeat_leaves_no_env_behind() {
        use std::os::unix::fs::PermissionsExt;
        let dir =
            std::env::temp_dir().join(format!("shutup-and-run-private-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("jobs.sqlite");
        let store = Store::open(&path).unwrap();
        let secret = "fake-queue-secret-not-real-0123456789";
        let row = RepeatRow {
            paused_until: 0,
            env_revision: 0,
            env_edit_id: None,
            id: "r1".into(),
            job_key: Some("queue-x".into()),
            request: serde_json::json!({"image": "alpine", "env": {"QUEUE_TOKEN": secret}})
                .to_string(),
            plan: serde_json::json!({"after_secs": 60}).to_string(),
            created_at: 1,
            runs: 1,
            failures: 0,
            last_job: None,
            accounted_job: None,
            next_at: 1,
            note: None,
            lent_to: None,
            may_yield: false,
        };
        store.insert_repeat(&row).unwrap();
        for name in ["jobs.sqlite", "jobs.sqlite-wal", "jobs.sqlite-shm"] {
            let mode = std::fs::metadata(dir.join(name))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600, "{name}");
        }
        assert!(store.delete_repeat("r1").unwrap());
        for name in ["jobs.sqlite", "jobs.sqlite-wal", "jobs.sqlite-shm"] {
            let bytes = std::fs::read(dir.join(name)).unwrap_or_default();
            let found = bytes.windows(secret.len()).any(|w| w == secret.as_bytes());
            assert!(!found, "the env is still in {name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }

    fn job(id: &str, key: Option<&str>, started: i64) -> NewJob {
        NewJob {
            id: id.into(),
            image: "alpine".into(),
            job_key: key.map(str::to_string),
            started_at: started,
            callback_url: None,
            managed: None,
            memory_limit: None,
            memory_reserved: None,
            memory_named: false,
            concurrency_key: None,
            repeat: None,
            label: None,
            run_mark: None,
            files: None,
        }
    }

    #[test]
    fn cancellations_do_not_add_failures_or_successes() {
        let store = temp_store();
        for (id, start, reason, code) in [
            ("aa", 1, REASON_EXITED, 0),
            ("bb", 3, REASON_EXITED, 1),
            ("cc", 5, REASON_LAUNCHER, 137),
        ] {
            let mut j = job(id, None, start);
            j.repeat = Some("r".into());
            store.insert_running(&j).unwrap();
            store.finish(id, start + 1, Some(code), reason, "").unwrap();
        }
        let stats = store.automation_history("r", 9, true).unwrap();
        assert_eq!(stats["last_success"], 2);
        assert_eq!(stats["last_failure"], 4);
        assert_eq!(stats["consecutive_failures"], 1);
        assert_eq!(stats["recent"].as_array().unwrap().len(), 3);
    }

    #[test]
    fn purge_drops_old_finished_rows_and_keeps_running() {
        let store = temp_store();
        let now = 1_700_000_000;
        store
            .insert_running(&job("aa", None, now - 40 * 86_400))
            .unwrap();
        store
            .finish("aa", now - 31 * 86_400, Some(0), REASON_EXITED, "")
            .unwrap();
        store
            .insert_running(&job("bb", None, now - 2 * 86_400))
            .unwrap();
        store
            .finish("bb", now - 86_400, Some(0), REASON_EXITED, "")
            .unwrap();
        store
            .insert_running(&job("cc", Some("live"), now - 100 * 86_400))
            .unwrap();

        let removed = store.purge_finished_before(now - 30 * 86_400).unwrap();
        assert_eq!(removed, 1);
        assert!(store.get("aa").unwrap().is_none());
        assert!(store.get("bb").unwrap().unwrap().is_finished());
        assert!(!store.get("cc").unwrap().unwrap().is_finished());
    }

    #[test]
    fn job_key_conflict_and_reasons() {
        let store = temp_store();
        store
            .insert_running(&job("aa11", Some("same"), 10))
            .unwrap();
        assert!(matches!(
            store.insert_running(&job("bb22", Some("same"), 11)),
            Err(StoreError::Conflict)
        ));
        let again = store.get_by_key("same").unwrap().unwrap();
        assert_eq!(again.id, "aa11");

        store
            .finish("aa11", 20, Some(137), REASON_LAUNCHER, "bye")
            .unwrap();
        let row = store.get("aa11").unwrap().unwrap();
        assert_eq!(row.reason.as_deref(), Some(REASON_LAUNCHER));
        assert_eq!(row.logs.as_deref(), Some("bye"));

        store
            .insert_terminal(&job("cc33", Some("bad"), 30), REASON_START_FAILED, None)
            .unwrap();
        assert_eq!(
            store.get_by_key("bad").unwrap().unwrap().reason.as_deref(),
            Some(REASON_START_FAILED)
        );
    }

    #[test]
    fn drain_flag_survives_reopen() {
        static N: AtomicU64 = AtomicU64::new(0);
        let n = N.fetch_add(1, Ordering::Relaxed);
        let dir =
            std::env::temp_dir().join(format!("shutup-and-run-drain-{n}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        let path = dir.join("jobs.sqlite");
        {
            let store = Store::open(&path).unwrap();
            assert!(!store.draining().unwrap());
            store.set_draining(true).unwrap();
        }
        let store = Store::open(&path).unwrap();
        assert!(store.draining().unwrap());
    }
    #[test]
    fn legacy_repeat_migration_and_edit_revision_survive_reopen_without_scheduler_changes() {
        let path =
            std::env::temp_dir().join(format!("shur-env-migration-{}.sqlite", std::process::id()));
        let _ = std::fs::remove_file(&path);
        let db = rusqlite::Connection::open(&path).unwrap();
        db.execute_batch("CREATE TABLE repeats (id TEXT PRIMARY KEY,job_key TEXT UNIQUE,request TEXT NOT NULL,plan TEXT NOT NULL,created_at INTEGER NOT NULL,runs INTEGER NOT NULL,failures INTEGER NOT NULL,last_job TEXT,accounted_job TEXT,next_at INTEGER NOT NULL,note TEXT,lent_to TEXT,may_yield INTEGER NOT NULL DEFAULT 0);
        INSERT INTO repeats VALUES ('legacy','stable-key','{\"image\":\"alpine\",\"env\":{\"KEY\":\"old\"}}','{\"after_secs\":60}',10,7,2,'job-a','job-b',99,'waiting',NULL,1);").unwrap();
        drop(db);
        let store = Store::open(&path).unwrap();
        let before = store.repeat("legacy").unwrap().unwrap();
        assert_eq!(before.env_revision, 0);
        assert_eq!(before.env_edit_id, None);
        let mut paused = before.clone();
        paused.paused_until = crate::repeat::NOT_DUE;
        assert!(store.configure_repeat(&paused, true).unwrap());
        drop(store);
        let store = Store::open(&path).unwrap();
        let before = store.repeat("legacy").unwrap().unwrap();
        assert_eq!(before.paused_until, crate::repeat::NOT_DUE);
        assert_eq!(store.repeats_waiting(1000, false).unwrap(), 0);
        let updated = before.request.replace("old", "new");
        assert!(store
            .edit_repeat_env("legacy", 1, &updated, "edit-a")
            .unwrap());
        assert!(!store.edit_repeat_env("legacy", 1, "{}", "edit-b").unwrap());
        drop(store);
        let store = Store::open(&path).unwrap();
        let mut after = store.repeat("legacy").unwrap().unwrap();
        assert_eq!(after.env_revision, 2);
        assert_eq!(after.env_edit_id.as_deref(), Some("edit-a"));
        assert_eq!(after.request, updated);
        after.request = before.request.clone();
        after.env_revision = 1;
        after.env_edit_id = None;
        assert_eq!(after, before);
        drop(store);
        let _ = std::fs::remove_file(path);
    }
}
