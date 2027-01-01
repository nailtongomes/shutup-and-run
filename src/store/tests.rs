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
    let dir = std::env::temp_dir().join(format!("shutup-and-run-private-{}", std::process::id()));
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
        request: serde_json::json!({"image": "alpine", "env": {"QUEUE_TOKEN": secret}}).to_string(),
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
    let dir = std::env::temp_dir().join(format!("shutup-and-run-drain-{n}-{}", std::process::id()));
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
