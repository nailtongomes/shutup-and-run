//! What a person deleted of the robots' folders is kept for a few days
//! (1.8.0, approved by the owner), out of every container's reach and out of
//! the robots' limit: a delete is how the limit is freed. A person brings it
//! back where it was, or ends it before its time. It goes by itself when its
//! days are over, and before that when the disk is low.

use super::{
    apart, discard, io, not_done, not_found, split, storage_of, top_of, Dir, Failed, Size, Storage,
    FULL, LIST_MAX, THERE,
};
use crate::launcher::Launcher;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

const DAYS: i64 = 7;
/// In the folder of each: what it is, and the thing itself.
const NOTE: &str = "what.json";
const ITEM: &str = "item";

/// What was deleted, and from where.
#[derive(Debug, Clone, Serialize, Deserialize)]
pub(super) struct What {
    /// None: the shared folder's.
    robot: Option<String>,
    /// None: the robot's whole folder.
    path: Option<String>,
    at: i64,
    #[serde(default)]
    folder: bool,
    /// Counted after it left.
    #[serde(default)]
    size: Option<Size>,
}

impl What {
    pub(super) fn new(robot: &Option<String>, path: &Option<String>, at: i64) -> Self {
        Self {
            robot: robot.clone(),
            path: path.clone(),
            at,
            folder: path.is_none(),
            size: None,
        }
    }
    fn until(&self) -> i64 {
        self.at + DAYS * 86_400
    }
}

fn is_id(id: &str) -> bool {
    !id.is_empty() && id.len() <= 64 && id.bytes().all(|b| b.is_ascii_hexdigit())
}

impl Storage {
    fn deleted(&self) -> PathBuf {
        self.dir.join("deleted")
    }

    /// Under what the machine keeps free no job starts: what was deleted
    /// takes no part in that. As for the micro apps removed.
    fn low(&self, least: u64) -> bool {
        self.disk_free().is_some_and(|free| free < least)
    }

    /// For how long what is deleted now may come back.
    pub(super) fn undo_days(&self, least: u64) -> i64 {
        match self.low(least) {
            true => 0,
            false => DAYS,
        }
    }

    /// Takes `name` of `from` out of the way; its id here.
    pub(super) fn put_away(
        &self,
        from: &Dir,
        name: &str,
        mut what: What,
    ) -> std::io::Result<String> {
        let from = from.at().join(name);
        what.folder = std::fs::symlink_metadata(&from)?.is_dir();
        let top = self.deleted();
        std::fs::create_dir_all(&top)?;
        Dir::open(&top)?.mode(0o700)?;
        let id = crate::launcher::random_id();
        let own = top.join(&id);
        std::fs::create_dir(&own)?;
        // Written first: with no note nobody would know where it goes back.
        let moved = write(&own, &what).and_then(|()| std::fs::rename(&from, own.join(ITEM)));
        if let Err(err) = moved {
            let _ = std::fs::remove_dir_all(&own);
            return Err(err);
        }
        Ok(id)
    }

    /// The one of this id. A folder with no thing in it was cut half way.
    fn deleted_one(&self, id: &str) -> Option<What> {
        let own = self.deleted().join(id);
        std::fs::symlink_metadata(own.join(ITEM)).ok()?;
        let note = std::fs::read(own.join(NOTE)).ok()?;
        serde_json::from_slice(&note).ok()
    }

    /// The ids of all of them, those that do not read included.
    fn deleted_ids(&self) -> Vec<(String, Option<What>)> {
        let all = std::fs::read_dir(self.deleted()).into_iter().flatten();
        let ids = all
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok());
        ids.filter(|id| is_id(id))
            .map(|id| {
                let what = self.deleted_one(&id);
                (id, what)
            })
            .collect()
    }

    /// Those that may come back, the last deleted first.
    pub(super) fn deleted_list(&self, now: i64) -> Vec<Value> {
        let mut all: Vec<(String, What)> = self
            .deleted_ids()
            .into_iter()
            .filter_map(|(id, what)| Some((id, what?)))
            .filter(|(_, what)| now < what.until())
            .collect();
        all.sort_by_key(|(_, what)| std::cmp::Reverse(what.at));
        all.truncate(LIST_MAX);
        all.into_iter()
            .map(|(id, what)| {
                json!({
                    "id": id,
                    "robot": what.robot,
                    "path": what.path,
                    "folder": what.folder,
                    "deleted_at": what.at,
                    "until": what.until(),
                    "files": what.size.map(|size| size.files),
                    "bytes": what.size.map(|size| size.bytes),
                })
            })
            .collect()
    }

    /// Counts what one has: apart, a large folder takes its time.
    fn count_deleted(&self, id: &str) {
        let own = self.deleted().join(id);
        let Some(mut what) = self.deleted_one(id) else {
            return;
        };
        what.size = Some(match what.folder {
            true => Dir::open(&own.join(ITEM)).map_or(Size::default(), |dir| dir.size()),
            false => Size {
                files: 1,
                bytes: std::fs::symlink_metadata(own.join(ITEM)).map_or(0, |m| super::on_disk(&m)),
            },
        });
        // Brought back meanwhile, there is no folder to write in.
        let _ = write(&own, &what);
    }
}

/// Whole or not at all.
fn write(own: &std::path::Path, what: &What) -> std::io::Result<()> {
    let part = own.join("what.part");
    std::fs::write(&part, serde_json::to_vec(what)?)?;
    std::fs::rename(part, own.join(NOTE))
}

impl Launcher {
    /// The robots' storage, with their files off too: what was deleted
    /// before that still has an end.
    fn storage_there(&self) -> Option<Storage> {
        let config = self.settings().robot_files_config.as_ref()?;
        Some(config.storage.clone())
    }

    pub(super) async fn after_delete(&self, id: String, for_good: bool) {
        let Some(storage) = self.storage_there() else {
            return;
        };
        if for_good {
            let _ = self.end_deleted_one(&storage, &id).await;
            return;
        }
        let _guard = self.files.counting.lock().await;
        let _ = tokio::task::spawn_blocking(move || storage.count_deleted(&id)).await;
    }

    /// Deletes one for good; whether it was there.
    async fn end_deleted_one(&self, storage: &Storage, id: &str) -> std::io::Result<bool> {
        let to = storage.trash().join(crate::launcher::random_id());
        {
            // Never in the middle of its coming back, nor of being counted.
            let _counted = self.files.counting.lock().await;
            let _guard = self.slots_guard().await;
            match std::fs::rename(storage.deleted().join(id), &to) {
                Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
                moved => moved?,
            }
        }
        let _ = tokio::task::spawn_blocking(move || discard(&to)).await;
        Ok(true)
    }

    /// Those whose days are over, and the oldest before that while the disk
    /// is low.
    pub(crate) async fn end_deleted(&self) {
        let Some(storage) = self.storage_there() else {
            return;
        };
        let of = storage.clone();
        let all = tokio::task::spawn_blocking(move || of.deleted_ids()).await;
        let mut all = all.unwrap_or_default();
        all.sort_by_key(|(_, what)| what.as_ref().map(|what| what.at));
        for (id, what) in all {
            // One that does not read cannot come back.
            let over = what.is_none_or(|what| self.now() >= what.until());
            if !over && !storage.low(self.settings().min_free_disk) {
                return;
            }
            match self.end_deleted_one(&storage, &id).await {
                Ok(_) => tracing::info!(over, "deleted files of a robot are gone for good"),
                Err(err) => {
                    tracing::warn!(error = %err, "deleted files of a robot are still here");
                }
            }
        }
    }
}

/// Back where it was. Not over what is there now, nor past the limit.
pub(super) async fn restore(
    State(launcher): State<Arc<Launcher>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Failed> {
    let storage = storage_of(&launcher)?;
    let of = storage.clone();
    let found = apart(move || {
        let what = is_id(&id).then(|| of.deleted_one(&id)).flatten();
        Ok((what.ok_or_else(not_found)?, id))
    });
    let (what, id) = found.await?;
    let _counted = launcher.files.counting.lock().await;
    let robot = what.robot.clone();
    if robot.is_some() {
        let used = launcher.files.used().unwrap_or(0);
        let limit = storage.limit(used);
        let more = what.size.map_or(0, |size| size.bytes);
        if used.saturating_add(more) > limit {
            let full = super::Refusal::Full { used, limit };
            return Err(Failed(StatusCode::CONFLICT, FULL, full.to_string()));
        }
    }
    launcher
        .while_robot_rests(robot.as_deref(), move || {
            let own = storage.deleted().join(&id);
            let there =
                |dir: &Dir, name: &str| std::fs::symlink_metadata(dir.at().join(name)).is_ok();
            let (dir, name) = match (&what.path, &what.robot) {
                (None, Some(robot)) => (Dir::open(&storage.robots()).map_err(io)?, robot.as_str()),
                (None, None) => return Err(not_found()),
                (Some(path), robot) => {
                    let (name, above) = split(path).ok_or_else(not_found)?;
                    let mode = match robot {
                        Some(robot) => {
                            let robots = Dir::open(&storage.robots()).map_err(io)?;
                            robots.make(robot, 0o777).map_err(io)?;
                            0o777
                        }
                        None => 0o755,
                    };
                    let top = top_of(&storage, robot.as_deref()).map_err(io)?;
                    let dir = above.iter().try_fold(top, |dir, name| dir.make(name, mode));
                    (dir.map_err(io)?, name)
                }
            };
            if there(&dir, name) {
                let why = "there is one of that name now";
                return Err(Failed(StatusCode::CONFLICT, THERE, why.into()));
            }
            std::fs::rename(own.join(ITEM), dir.at().join(name)).map_err(io)?;
            let _ = std::fs::remove_dir_all(own);
            Ok(())
        })
        .await??;
    launcher.measure_files(robot).await;
    tracing::info!("deleted files of a robot were brought back");
    Ok(Json(json!({"restored": true})))
}

/// Deleted for good before its time.
pub(super) async fn end(
    State(launcher): State<Arc<Launcher>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Failed> {
    let storage = storage_of(&launcher)?;
    let there = match is_id(&id) {
        true => launcher
            .end_deleted_one(&storage, &id)
            .await
            .map_err(not_done)?,
        false => false,
    };
    match there {
        true => Ok(Json(json!({"deleted": true}))),
        false => Err(not_found()),
    }
}
