//! The jobs: each one's row, from its start to its callback and its purge.

use super::*;

impl Store {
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
}
