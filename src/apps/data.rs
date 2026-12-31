//! A micro app's own folder: `/data` in its container, `apps/NAME` beside the
//! robots' folders on the machine (`src/robotfiles.rs`, whose rules of links
//! hold here: what is inside was written by a container that may be root).

use super::{conflict, container, find, not_done, Failed, DATA_NOT_READ};
use crate::launcher::Launcher;
use crate::robotfiles::Dir;
use crate::zipped::{lengths, zip, MISSED, MOST_ZIPPED};
use axum::extract::{Path, State};
use axum::http::{header, HeaderValue};
use axum::response::Response;
use std::fs::File;
use std::path::PathBuf;
use std::sync::Arc;

impl Launcher {
    pub(super) fn storage(&self) -> std::io::Result<crate::robotfiles::Storage> {
        let config = self.settings().robot_files_config.as_ref();
        config
            .map(|config| config.storage.clone())
            .ok_or_else(|| std::io::ErrorKind::NotFound.into())
    }

    pub(super) fn data_folder(&self, name: &str) -> std::io::Result<PathBuf> {
        Ok(self.storage()?.dir.join("apps").join(name))
    }

    /// The folder, made when it is not there: open to whatever user the
    /// container runs as, under one only this service enters.
    pub(super) fn data_of(&self, name: &str) -> std::io::Result<PathBuf> {
        let storage = self.storage()?;
        storage.ready()?;
        let apps = storage.dir.join("apps");
        std::fs::create_dir_all(&apps)?;
        let top = Dir::open(&apps)?;
        top.mode(0o700)?;
        top.make(name, 0o777)?;
        Ok(apps.join(name))
    }
}

/// Its folder as one zip. The app is held still while its files are copied,
/// so that a database is one moment of it and not two.
pub(super) async fn take(
    State(launcher): State<Arc<Launcher>>,
    Path(name): Path<String>,
) -> Result<Response, Failed> {
    super::whole(take_it(launcher, name)).await
}

async fn take_it(launcher: Arc<Launcher>, name: String) -> Result<Response, Failed> {
    let app = find(&launcher, &name)?;
    let not_read = |why: String| conflict(DATA_NOT_READ, why);
    let folder = launcher.data_of(&name).map_err(not_done)?;
    // By their length: one with holes takes less of the disk than of a zip.
    let of = folder.clone();
    let size = tokio::task::spawn_blocking(move || Dir::open(&of).map(|dir| lengths(&dir)));
    let size = size.await.map_err(not_done)?.map_err(not_done)?;
    let free = crate::resources::disk_free(&folder).unwrap_or(u64::MAX);
    let least = launcher.settings().min_free_disk;
    if size > MOST_ZIPPED || free < size.saturating_add(least) {
        return Err(not_read(format!(
            "its folder has {}, too much for a download here: copy it at the machine",
            crate::resources::human(size)
        )));
    }
    let _held = launcher.apps.hold(&name, "copying", launcher.now())?;
    let to = launcher.storage().map_err(not_done)?.trash();
    let to = to.join(format!("{}.zip", crate::launcher::random_id()));
    let id = container(&name);
    let still = app.on && launcher.runtime().app_pause(&id, true).await.is_ok();
    let copied = tokio::task::spawn_blocking(move || {
        let made = Dir::open(&folder).and_then(|dir| zip(&dir, &to));
        // Open, it is read to the end; its name is of no more use.
        let opened = made.and_then(|missed| Ok((File::open(&to)?, missed)));
        let _ = std::fs::remove_file(&to);
        opened
    })
    .await;
    if still {
        if let Err(err) = launcher.runtime().app_pause(&id, false).await {
            tracing::warn!(app = %name, error = %err, "micro app: did not go on after the copy");
        }
    }
    let (file, missed) = copied
        .map_err(not_done)?
        .map_err(|err| not_read(err.to_string()))?;
    let bytes = file.metadata().map_err(not_done)?.len();
    tracing::info!(app = %name, bytes, missed, "micro app: its folder was given");
    let mut answer = crate::outputs::stream(file, bytes);
    let headers = answer.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    if missed > 0 {
        headers.insert(MISSED, missed.into());
    }
    if let Ok(value) = HeaderValue::from_str(&format!("attachment; filename=\"{name}.zip\"")) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    Ok(answer)
}
