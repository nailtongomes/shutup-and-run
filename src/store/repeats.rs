//! The repeats: their rows, when each is due, and what each run left.

use super::*;

impl Store {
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

    pub(super) fn count_repeats(
        &self,
        filter: &str,
        now: i64,
        demand: bool,
    ) -> Result<usize, StoreError> {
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
}
