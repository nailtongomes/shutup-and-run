//! The machine's capacity, its changes, and what each task used.

use super::*;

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
}
