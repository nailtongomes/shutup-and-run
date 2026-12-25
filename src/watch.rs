//! Watch links of one run (0.2.66, `src/webpanel.rs`): `{watch}` in a push
//! from the web panel becomes, for each job, a link of its own,
//! `/w/SECRET`, that opens that job's screen to watch while it runs, and
//! nothing else. Only the SHA-256 of a secret is kept (`web-watch.json`,
//! mode 600), with the server, the server's identity when it was made and
//! the job's `job_key`: the job id is not known before the job is taken,
//! the key is.
//!
//! A link waits for its job to be listed as running, opens while it is,
//! and ends when the job is no longer listed, when it was never listed
//! within `START_SECS`, after `MAX_SECS`, or when the administrator ends
//! it. An ended link is remembered `KEEP_ENDED_SECS`, so it says it ended
//! rather than counting as a wrong link, then forgotten.

use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::{Path, PathBuf};

pub const FILE: &str = "web-watch.json";
/// Links not ended at once.
pub const MAX: usize = 2000;
/// A link whose job is never seen running in this ends.
pub const START_SECS: i64 = 3600;
/// A link ends this long after it was made, whatever its job does.
pub const MAX_SECS: i64 = 7 * 86_400;
/// An ended link says so this long, then is forgotten.
pub const KEEP_ENDED_SECS: i64 = 86_400;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub struct Watch {
    pub id: String,
    pub sha256: String,
    pub server: String,
    /// The server's identity when the link was made (`Server::identity`).
    pub bound: String,
    pub job_key: String,
    /// One made for a job that runs already (0.4.3): its id, which decides
    /// instead of the `job_key`.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub job: Option<String>,
    /// And the agent's key that asked for it: it lasts while that key may.
    #[serde(default, skip_serializing_if = "Option::is_none")]
    pub by: Option<String>,
    pub made: i64,
    /// When its job was last seen running.
    #[serde(default)]
    pub seen: Option<i64>,
    #[serde(default)]
    pub ended: Option<i64>,
}

impl Watch {
    pub fn state(&self) -> &'static str {
        match (self.ended, self.seen) {
            (Some(_), _) => "ended",
            (None, Some(_)) => "running",
            (None, None) => "waiting",
        }
    }

    /// What the administrator's page shows: never the secret or its hash.
    pub fn public(&self) -> Value {
        json!({
            "id": self.id,
            "server": self.server,
            "job_key": self.job_key,
            "made": self.made,
            "seen": self.seen,
            "ended": self.ended,
            "state": self.state(),
        })
    }
}

/// What a link of a job that runs already is of.
pub struct Of<'a> {
    pub server: &'a str,
    pub bound: &'a str,
    pub job: &'a str,
    pub job_key: &'a str,
    pub by: &'a str,
}

pub struct Watches {
    dir: Option<PathBuf>,
    list: Vec<Watch>,
    dirty: bool,
}

impl Watches {
    /// The file in `dir`; an unreadable one is set aside, and its links
    /// stop opening.
    pub fn open(dir: &Path) -> Watches {
        let path = dir.join(FILE);
        let list = match std::fs::read_to_string(&path) {
            Ok(text) => serde_json::from_str(&text).unwrap_or_else(|e| {
                tracing::warn!("web panel: {}: {e}: set aside", path.display());
                let _ = std::fs::rename(&path, dir.join(format!("{FILE}.bad")));
                Vec::new()
            }),
            Err(_) => Vec::new(),
        };
        Watches {
            dir: Some(dir.to_path_buf()),
            list,
            dirty: false,
        }
    }

    #[cfg(test)]
    pub fn in_memory() -> Watches {
        Watches {
            dir: None,
            list: Vec::new(),
            dirty: false,
        }
    }

    /// A new link for the job `job_key` about to be pushed to `server`.
    /// `id` and `secret` are the caller's random values.
    pub fn make(
        &mut self,
        server: &str,
        bound: &str,
        job_key: &str,
        id: String,
        secret: &str,
        now: i64,
    ) -> Result<(), String> {
        self.forget(now);
        if self.list.iter().filter(|w| w.ended.is_none()).count() >= MAX {
            return Err(format!(
                "{MAX} watch links are open: end some on the page Client links and access first"
            ));
        }
        self.list.push(Watch {
            id,
            sha256: crate::webpanel::sha256_hex(secret),
            server: server.to_string(),
            bound: bound.to_string(),
            job_key: job_key.to_string(),
            job: None,
            by: None,
            made: now,
            seen: None,
            ended: None,
        });
        self.dirty = true;
        Ok(())
    }

    /// A new link for one job that runs already.
    pub fn make_for(&mut self, of: Of, id: String, secret: &str, now: i64) -> Result<(), String> {
        self.make(of.server, of.bound, of.job_key, id, secret, now)?;
        let made = self.list.last_mut().expect("just made");
        made.job = Some(of.job.to_string());
        made.by = Some(of.by.to_string());
        // It runs: gone from the list, it ended.
        made.seen = Some(now);
        Ok(())
    }

    /// Links made for pushes that were not taken: gone, not ended.
    pub fn unmake(&mut self, ids: &[String]) {
        let before = self.list.len();
        self.list.retain(|w| !ids.contains(&w.id));
        self.dirty |= self.list.len() != before;
    }

    /// The link of a secret, ended or not.
    pub fn find(&self, secret: &str) -> Option<Watch> {
        if secret.len() > 128 {
            return None;
        }
        let hash = crate::webpanel::sha256_hex(secret);
        self.list
            .iter()
            .find(|w| crate::webpanel::same_hash(&w.sha256, &hash))
            .cloned()
    }

    pub fn by_id(&self, id: &str) -> Option<&Watch> {
        self.list.iter().find(|w| w.id == id)
    }

    /// Ends a link now (the administrator's End). Whether it was open.
    pub fn end(&mut self, id: &str, now: i64) -> bool {
        match self
            .list
            .iter_mut()
            .find(|w| w.id == id && w.ended.is_none())
        {
            Some(w) => {
                w.ended = Some(now);
                self.dirty = true;
                true
            }
            None => false,
        }
    }

    /// One look at every open link: `running` says whether its job is
    /// listed as running on its server now (`None`: the server was not
    /// read, so nothing is concluded). Whether a link ended.
    pub fn sweep(&mut self, now: i64, running: impl Fn(&Watch) -> Option<bool>) -> bool {
        let mut ended = false;
        for w in self.list.iter_mut().filter(|w| w.ended.is_none()) {
            let end = match running(w) {
                Some(true) => {
                    w.seen = Some(now);
                    self.dirty = true;
                    false
                }
                Some(false) => w.seen.is_some(),
                None => false,
            } || (w.seen.is_none() && now - w.made >= START_SECS)
                || now - w.made >= MAX_SECS;
            if end {
                w.ended = Some(now);
                self.dirty = true;
                ended = true;
            }
        }
        self.forget(now);
        ended
    }

    fn forget(&mut self, now: i64) {
        let before = self.list.len();
        self.list
            .retain(|w| w.ended.is_none_or(|at| now - at < KEEP_ENDED_SECS));
        self.dirty |= self.list.len() != before;
    }

    /// Newest first.
    pub fn list(&self) -> Vec<Value> {
        self.list.iter().rev().map(Watch::public).collect()
    }

    /// Writes the file when something changed.
    pub fn save(&mut self) {
        if !self.dirty {
            return;
        }
        let Some(dir) = &self.dir else {
            self.dirty = false;
            return;
        };
        let text = serde_json::to_string(&self.list).unwrap_or_default();
        match crate::monitor::write_private(dir, FILE, &text) {
            Ok(()) => self.dirty = false,
            Err(e) => tracing::warn!("web panel: {FILE}: {e}"),
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn made(watches: &mut Watches, id: &str, now: i64) {
        watches
            .make(
                "s1",
                "ID",
                &format!("key-{id}"),
                id.into(),
                &format!("secret-{id}"),
                now,
            )
            .unwrap();
    }

    #[test]
    fn a_link_waits_runs_and_ends_with_its_job() {
        let mut w = Watches::in_memory();
        made(&mut w, "a", 1000);
        assert_eq!(w.find("secret-a").unwrap().state(), "waiting");
        assert!(w.find("secret-b").is_none());
        // Not read: nothing concluded.
        assert!(!w.sweep(1010, |_| None));
        assert!(!w.sweep(1020, |_| Some(false)));
        assert_eq!(w.find("secret-a").unwrap().state(), "waiting");
        assert!(!w.sweep(1030, |_| Some(true)));
        assert_eq!(w.find("secret-a").unwrap().state(), "running");
        assert!(w.sweep(1040, |_| Some(false)));
        let ended = w.find("secret-a").unwrap();
        assert_eq!((ended.state(), ended.ended), ("ended", Some(1040)));
        // Remembered a day, then forgotten.
        w.sweep(1040 + KEEP_ENDED_SECS - 1, |_| None);
        assert!(w.find("secret-a").is_some());
        w.sweep(1040 + KEEP_ENDED_SECS, |_| None);
        assert!(w.find("secret-a").is_none());
    }

    #[test]
    fn a_link_never_started_or_too_old_ends() {
        let mut w = Watches::in_memory();
        made(&mut w, "a", 0);
        made(&mut w, "b", 0);
        w.sweep(10, |x| Some(x.id == "b"));
        assert!(w.sweep(START_SECS, |x| Some(x.id == "b")));
        assert_eq!(w.by_id("a").unwrap().state(), "ended");
        assert_eq!(w.by_id("b").unwrap().state(), "running");
        assert!(w.sweep(MAX_SECS, |_| Some(true)));
        assert_eq!(w.by_id("b").unwrap().state(), "ended");
    }

    #[test]
    fn unmade_links_are_gone_and_ended_ones_say_so() {
        let mut w = Watches::in_memory();
        made(&mut w, "a", 0);
        made(&mut w, "b", 0);
        w.unmake(&["a".to_string()]);
        assert!(w.find("secret-a").is_none());
        assert!(w.end("b", 5));
        assert!(!w.end("b", 6));
        assert_eq!(w.by_id("b").unwrap().ended, Some(5));
        let listed = w.list();
        assert_eq!(listed.len(), 1);
        assert!(!listed[0].to_string().contains("secret"));
        assert!(!listed[0]
            .to_string()
            .contains(&w.by_id("b").unwrap().sha256));
    }

    #[test]
    fn the_file_keeps_hashes_only() {
        let dir = std::env::temp_dir().join(format!("sar-watch-{}", std::process::id()));
        std::fs::create_dir_all(&dir).unwrap();
        let mut w = Watches::open(&dir);
        w.make("s1", "ID", "key-1", "a".into(), "fictitious-secret-1", 0)
            .unwrap();
        w.save();
        let text = std::fs::read_to_string(dir.join(FILE)).unwrap();
        assert!(!text.contains("fictitious-secret-1"));
        #[cfg(unix)]
        {
            use std::os::unix::fs::PermissionsExt;
            let mode = std::fs::metadata(dir.join(FILE))
                .unwrap()
                .permissions()
                .mode();
            assert_eq!(mode & 0o777, 0o600);
        }
        assert!(Watches::open(&dir).find("fictitious-secret-1").is_some());
        std::fs::write(dir.join(FILE), "not json").unwrap();
        assert!(Watches::open(&dir).find("fictitious-secret-1").is_none());
        assert!(dir.join(format!("{FILE}.bad")).exists());
        let _ = std::fs::remove_dir_all(&dir);
    }
}
