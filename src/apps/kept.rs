//! A micro app removed is kept for a few days (1.7.0, approved by the owner):
//! what it was made of and its folder, off the air and with no slot. A person
//! brings it back from the panel, stopped, or ends it before its time.

use super::{conflict, container, find, here, invalid, not_done, view, App, Failed};
use super::{EXISTS, NOT_FOUND};
use crate::launcher::Launcher;
use axum::extract::{Path, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::path::PathBuf;
use std::sync::Arc;

pub(super) const DAYS: i64 = 7;

#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
pub(super) struct Removed {
    at: i64,
    /// Its folder, as measured last.
    bytes: Option<u64>,
}

impl Removed {
    /// Its row and its folder. No app's name has a dot.
    pub(super) fn id(&self, name: &str) -> String {
        format!("{name}.{}", self.at)
    }

    fn until(&self) -> i64 {
        self.at + DAYS * 86_400
    }
}

/// A removed app's row: one a server before 1.7.0 does not read, or it would
/// take the app for one that is on, and start it.
#[derive(Serialize, Deserialize)]
struct Row {
    removed_app: App,
}

/// Any row of the table: an app's, or a removed one's.
pub(super) fn read(text: &str) -> serde_json::Result<App> {
    serde_json::from_str::<Row>(text)
        .map(|row| row.removed_app)
        .or_else(|_| serde_json::from_str(text))
}

/// Moves a folder; that there is none to move is not a failure.
fn shift(from: &std::path::Path, to: &std::path::Path) -> Result<(), Failed> {
    match std::fs::rename(from, to) {
        Err(err) if err.kind() != std::io::ErrorKind::NotFound => Err(not_done(err)),
        _ => Ok(()),
    }
}

impl Launcher {
    fn removed_folder(&self, id: &str) -> std::io::Result<PathBuf> {
        let folder = self.storage()?.dir.join("apps-removed");
        std::fs::create_dir_all(&folder)?;
        crate::robotfiles::Dir::open(&folder)?.mode(0o700)?;
        Ok(folder.join(id))
    }

    /// Takes an app whose containers are gone off the list, with its folder.
    pub(super) fn put_away(&self, name: &str) -> Result<(), Failed> {
        let mut app = find(self, name)?;
        let removed = Removed {
            at: self.now(),
            bytes: self.apps.look(name).data.map(|size| size.bytes),
        };
        let id = removed.id(name);
        app.removed = Some(removed);
        app.note = None;
        // Written first: a folder with no row would stay for good.
        let row = Row { removed_app: app };
        let text = serde_json::to_string(&row).map_err(not_done)?;
        let app = row.removed_app;
        self.store().save_app(&id, &text).map_err(not_done)?;
        let moved = self.data_folder(name).and_then(|from| {
            let to = self.removed_folder(&id)?;
            Ok((from, to))
        });
        let moved = moved.map_err(not_done);
        if let Err(why) = moved.and_then(|(from, to)| shift(&from, &to)) {
            let _ = self.store().delete_app(&id);
            return Err(why);
        }
        self.store().delete_app(name).map_err(not_done)?;
        self.apps.all.lock().expect("apps").remove(name);
        self.apps.removed.lock().expect("apps").insert(id, app);
        Ok(())
    }

    /// Those that may still come back, the last removed first.
    pub(super) fn removed_apps(&self) -> Vec<Value> {
        let removed = self.apps.removed.lock().expect("apps");
        let mut all: Vec<(&String, &App, &Removed)> = removed
            .iter()
            .filter_map(|(id, app)| Some((id, app, app.removed.as_ref()?)))
            .collect();
        all.sort_by_key(|(.., removed)| std::cmp::Reverse(removed.at));
        all.into_iter()
            .map(|(id, app, removed)| {
                json!({
                    "id": id,
                    "name": app.name,
                    "image": app.spec.image,
                    "code": app.spec.code,
                    "was_on": app.on,
                    "removed_at": removed.at,
                    "until": removed.until(),
                    "data_bytes": removed.bytes,
                })
            })
            .collect()
    }

    /// Deletes one for good.
    async fn end_one(&self, id: &str) -> Result<(), Failed> {
        let to = {
            // Never in the middle of its coming back.
            let _slots = self.slots_guard().await;
            of_id(self, id)?;
            let folder = self.removed_folder(id).map_err(not_done)?;
            let trash = self.storage().map_err(not_done)?.trash();
            let to = trash.join(crate::launcher::random_id());
            shift(&folder, &to)?;
            self.store().delete_app(id).map_err(not_done)?;
            self.apps.removed.lock().expect("apps").remove(id);
            to
        };
        if to.exists() {
            let _ = tokio::task::spawn_blocking(move || crate::robotfiles::discard(&to)).await;
        }
        Ok(())
    }

    /// Those whose days are over; and the oldest before that, while the disk
    /// is so low that no job starts.
    pub(super) async fn end_removed(&self) {
        loop {
            let oldest = {
                let removed = self.apps.removed.lock().expect("apps");
                let all = removed.iter().filter_map(|(id, app)| {
                    let removed = app.removed.as_ref()?;
                    Some((removed.at, removed.until(), id.clone()))
                });
                all.min()
            };
            let Some((_, until, id)) = oldest else { return };
            let over = self.now() >= until;
            let low = || {
                let free = self.storage().ok();
                let free = free.and_then(|storage| crate::resources::disk_free(&storage.dir));
                free.is_some_and(|free| free < self.settings().min_free_disk)
            };
            if !over && !low() {
                return;
            }
            if let Err(Failed(_, _, why)) = self.end_one(&id).await {
                tracing::warn!(app = %id, error = %why, "micro app: one that was removed is still here");
                return;
            }
            tracing::info!(app = %id, over, "micro app: one that was removed is gone for good");
        }
    }
}

fn of_id(launcher: &Launcher, id: &str) -> Result<App, Failed> {
    here(launcher)?;
    let removed = launcher.apps.removed.lock().expect("apps");
    removed.get(id).cloned().ok_or_else(|| {
        Failed(
            StatusCode::NOT_FOUND,
            NOT_FOUND,
            "no removed micro app of that id here: its days may be over".into(),
        )
    })
}

/// Back as it was, and stopped: whether it fits now is asked by its start.
pub(super) async fn restore(
    State(launcher): State<Arc<Launcher>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Failed> {
    super::whole(restore_it(launcher, id)).await
}

async fn restore_it(launcher: Arc<Launcher>, id: String) -> Result<Json<Value>, Failed> {
    let _slots = launcher.slots_guard().await;
    let mut app = of_id(&launcher, &id)?;
    let name = app.name.clone();
    if launcher.apps.get(&name).is_some() {
        return Err(conflict(EXISTS, format!("{name} is another app here now")));
    }
    let there = launcher.runtime().app_see(&container(&name)).await;
    if there.map_err(not_done)?.is_some() {
        return Err(invalid(format!(
            "a container of {name} is still at the machine"
        )));
    }
    let held = launcher.apps.hold(&name, "restoring", launcher.now())?;
    app.removed = None;
    app.on = false;
    let to = launcher.data_folder(&name).map_err(not_done)?;
    let from = launcher.removed_folder(&id).map_err(not_done)?;
    shift(&from, &to)?;
    launcher.keep_app(&app)?;
    launcher.store().delete_app(&id).map_err(not_done)?;
    launcher.apps.removed.lock().expect("apps").remove(&id);
    launcher.measure_app(&name).await;
    tracing::info!(app = %name, "micro app: one that was removed is back");
    drop(held);
    Ok(Json(view(&launcher, &app)))
}

/// Deleted before its time.
pub(super) async fn end(
    State(launcher): State<Arc<Launcher>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Failed> {
    super::whole(async move {
        launcher.end_one(&id).await?;
        tracing::info!(app = %id, "micro app: one that was removed was deleted on request");
        Ok(Json(json!({"id": id, "deleted": true})))
    })
    .await
}
