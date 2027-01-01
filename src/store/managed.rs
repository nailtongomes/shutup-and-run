//! The managed containers: what each is, and what was asked of it.

use super::*;

impl Store {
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
    pub(super) fn set_managed(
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
}
