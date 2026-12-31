//! When each micro app was asked for last (1.8.0, approved by the owner), so
//! that a forgotten one, holding a slot, is seen on its card. A time and
//! nothing of who came. Kept in a file now and then: a few minutes lost with
//! a crash are no loss.

use super::*;
use std::collections::BTreeMap;

const FILE: &str = "web-visits.json";
const KEEP_SECS: i64 = 600;

#[derive(Clone, Serialize, Deserialize)]
struct Seen {
    /// Before this nobody was counting.
    since: i64,
    #[serde(default)]
    apps: BTreeMap<String, i64>,
}

struct Now {
    seen: Seen,
    changed: bool,
    kept_at: i64,
}

pub(super) struct Visits(Mutex<Now>);

impl Visits {
    pub(super) fn open(dir: &Path) -> Visits {
        let now = crate::status::now_unix();
        let kept = std::fs::read(dir.join(FILE)).ok();
        let kept = kept.and_then(|text| serde_json::from_slice::<Seen>(&text).ok());
        Visits(Mutex::new(Now {
            // Written at the next turn, so that the count has a beginning.
            changed: kept.is_none(),
            kept_at: 0,
            seen: kept.unwrap_or(Seen {
                since: now,
                apps: BTreeMap::new(),
            }),
        }))
    }

    pub(super) fn saw(&self, app: &str, now: i64) {
        let mut of = self.0.lock().expect("visits");
        of.seen.apps.insert(app.to_string(), now);
        of.changed = true;
    }

    pub(super) fn forget(&self, app: &str) {
        let mut of = self.0.lock().expect("visits");
        of.changed |= of.seen.apps.remove(app).is_some();
    }

    pub(super) fn last(&self, app: &str) -> Option<i64> {
        self.0.lock().expect("visits").seen.apps.get(app).copied()
    }

    pub(super) fn since(&self) -> i64 {
        self.0.lock().expect("visits").seen.since
    }

    /// Writes them when it is time, or `at_once`: the panel is ending.
    pub(super) fn keep(&self, dir: &Path, now: i64, at_once: bool) {
        let mut of = self.0.lock().expect("visits");
        if !of.changed || (!at_once && now - of.kept_at < KEEP_SECS) {
            return;
        }
        let text = serde_json::to_string(&of.seen).unwrap_or_default();
        match write_private(dir, FILE, &(text + "\n")) {
            Ok(()) => of.changed = false,
            Err(e) => tracing::warn!("web panel: {FILE}: {e}"),
        }
        of.kept_at = now;
    }
}
