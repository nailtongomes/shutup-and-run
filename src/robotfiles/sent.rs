//! Files the web panel keeps here to give by a link, or got by one (1.9.0,
//! approved by the owner). Out of every container's reach and of the robots'
//! limit, with as much room as that limit of their own: what is shared never
//! stops a robot. Each has an end, and this service deletes it then by
//! itself, for good: the panel may be gone by that day.

use super::{
    apart, bad_name, discard, io, not_done, not_found, receive, storage_of, Dir, Failed, Size,
    Storage, FULL, MAX_UPLOAD, THERE, TOO_LARGE,
};
use crate::launcher::Launcher;
use axum::extract::{Path, Query, Request, State};
use axum::http::{header, StatusCode};
use axum::response::Response;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use std::fs::File;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::{Duration, SystemTime};

/// The panel asks for 30 at most, and counts its links a little longer.
const MAX_DAYS: i64 = 31;
const MOST: usize = 1000;
const NOTE: &str = "what.json";
const ITEM: &str = "item";
/// With no note after this long, its sender was cut.
const CUT_AFTER: Duration = Duration::from_secs(6 * 3600);

#[derive(Debug, Clone, Serialize, Deserialize)]
struct What {
    name: String,
    at: i64,
    until: i64,
    bytes: u64,
}

fn is_id(id: &str) -> bool {
    (16..=64).contains(&id.len()) && id.bytes().all(|b| b.is_ascii_hexdigit())
}

/// It is only told back, and names no path here.
fn is_name(name: &str) -> bool {
    !name.trim().is_empty()
        && name.chars().count() <= 200
        && !name.chars().any(|c| c.is_control() || "/\\".contains(c))
}

fn until_ok(until: i64, now: i64) -> Result<(), Failed> {
    match until > now && until <= now + MAX_DAYS * 86_400 {
        true => Ok(()),
        false => Err(bad_name("until is a time in the next 31 days")),
    }
}

impl Storage {
    pub(super) fn sent(&self) -> PathBuf {
        self.dir.join("sent")
    }

    fn sent_one(&self, id: &str) -> Option<What> {
        let note = std::fs::read(self.sent().join(id).join(NOTE)).ok()?;
        serde_json::from_slice(&note).ok()
    }

    fn sent_ids(&self) -> Vec<(String, Option<What>)> {
        let all = std::fs::read_dir(self.sent()).into_iter().flatten();
        let ids = all
            .flatten()
            .filter_map(|e| e.file_name().into_string().ok());
        ids.filter(|id| is_id(id))
            .map(|id| {
                let what = self.sent_one(&id);
                (id, what)
            })
            .collect()
    }

    pub(super) fn sent_size(&self) -> Size {
        let all = self.sent_ids().into_iter().filter_map(|(_, what)| what);
        all.fold(Size::default(), |sum, what| Size {
            files: sum.files + 1,
            bytes: sum.bytes.saturating_add(what.bytes),
        })
    }

    /// Whether one that has no note was being sent long ago.
    fn cut(&self, id: &str) -> bool {
        let made = std::fs::metadata(self.sent().join(id)).and_then(|meta| meta.modified());
        made.is_ok_and(|at| {
            SystemTime::now()
                .duration_since(at)
                .is_ok_and(|ago| ago > CUT_AFTER)
        })
    }

    /// Deleted for good; whether it was there.
    fn end_sent(&self, id: &str) -> std::io::Result<bool> {
        let to = self.trash().join(crate::launcher::random_id());
        match std::fs::rename(self.sent().join(id), &to) {
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(false),
            moved => moved?,
        }
        discard(&to);
        Ok(true)
    }
}

/// Whole or not at all: with no note it is nobody's.
fn write(own: &std::path::Path, what: &What) -> std::io::Result<()> {
    let part = own.join("what.part");
    std::fs::write(&part, serde_json::to_vec(what)?)?;
    std::fs::rename(part, own.join(NOTE))
}

/// The folder of one on its way in: gone with it when it does not arrive
/// whole, the caller hanging up included.
struct Coming(Option<PathBuf>);

impl Drop for Coming {
    fn drop(&mut self) {
        if let Some(own) = self.0.take() {
            let _ = std::fs::remove_dir_all(own);
        }
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Asked {
    name: String,
    until: i64,
}

/// `PUT /v1/files/sent/{id}?name=&until=`: the body is the file. The caller
/// makes the id, so that a lost answer leaves nothing it cannot name.
pub(super) async fn put(
    State(launcher): State<Arc<Launcher>>,
    Path(id): Path<String>,
    Query(asked): Query<Asked>,
    request: Request,
) -> Result<Json<Value>, Failed> {
    let storage = storage_of(&launcher)?;
    if !is_id(&id) || !is_name(&asked.name) {
        return Err(bad_name(
            "the id is 16 to 64 hex digits, and name a file's name with no folder",
        ));
    }
    let now = launcher.now();
    until_ok(asked.until, now)?;
    let length = request.headers().get(header::CONTENT_LENGTH);
    let length = length.and_then(|v| v.to_str().ok()?.parse::<u64>().ok());
    let Some(length) = length else {
        let why = "say the file's size: Content-Length".into();
        return Err(Failed(StatusCode::LENGTH_REQUIRED, TOO_LARGE, why));
    };
    if length > MAX_UPLOAD {
        let why = format!("{MAX_UPLOAD} bytes is the most a file sent here may have");
        return Err(Failed(StatusCode::PAYLOAD_TOO_LARGE, TOO_LARGE, why));
    }
    let limit = storage.limit(launcher.files.used().unwrap_or(0));
    let least = launcher.settings().min_free_disk.saturating_add(length);
    let of = storage.clone();
    let own = storage.sent().join(&id);
    let (coming, file) = apart(move || {
        let full = |why: &str| Failed(StatusCode::INSUFFICIENT_STORAGE, FULL, why.into());
        let has = of.sent_size();
        if has.files as usize >= MOST || has.bytes.saturating_add(length) > limit {
            return Err(full("the shared files take as much as they may here"));
        }
        if of.disk_free().is_some_and(|free| free < least) {
            return Err(full("this machine's disk has no room for it"));
        }
        of.ready().map_err(io)?;
        std::fs::create_dir_all(of.sent()).map_err(io)?;
        Dir::open(&of.sent())
            .and_then(|dir| dir.mode(0o700))
            .map_err(io)?;
        match std::fs::create_dir(&own) {
            Err(err) if err.kind() == std::io::ErrorKind::AlreadyExists => {
                let why = "there is one of that id".into();
                return Err(Failed(StatusCode::CONFLICT, THERE, why));
            }
            made => made.map_err(io)?,
        }
        let coming = Coming(Some(own.clone()));
        let file = File::options()
            .write(true)
            .create_new(true)
            .open(own.join(ITEM));
        Ok((coming, file.map_err(io)?))
    })
    .await?;
    receive(file, request.into_body(), length).await?;
    let what = What {
        name: asked.name,
        at: now,
        until: asked.until,
        bytes: length,
    };
    let of = storage.clone();
    let size = apart(move || {
        let mut coming = coming;
        if let Some(own) = &coming.0 {
            write(own, &what).map_err(io)?;
        }
        coming.0 = None;
        Ok(of.sent_size())
    });
    launcher.files.set_sent(size.await?);
    tracing::info!(bytes = length, "a file to share was kept");
    Ok(Json(
        json!({"id": id, "bytes": length, "until": asked.until}),
    ))
}

/// `GET /v1/files/sent/{id}`.
pub(super) async fn give(
    State(launcher): State<Arc<Launcher>>,
    Path(id): Path<String>,
) -> Result<Response, Failed> {
    let storage = storage_of(&launcher)?;
    let now = launcher.now();
    let (file, bytes) = apart(move || {
        let what = is_id(&id).then(|| storage.sent_one(&id)).flatten();
        let live = what.is_some_and(|what| now < what.until);
        let own = storage.sent().join(&id);
        let file = live.then(|| File::open(own.join(ITEM)));
        let file = file.ok_or_else(not_found)?.map_err(io)?;
        let bytes = file.metadata().map_err(io)?.len();
        Ok((file, bytes))
    })
    .await?;
    tracing::info!(bytes, "a shared file was given");
    Ok(crate::outputs::stream(file, bytes))
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Until {
    until: i64,
}

/// `POST /v1/files/sent/{id}`: kept until another time.
pub(super) async fn keep(
    State(launcher): State<Arc<Launcher>>,
    Path(id): Path<String>,
    body: axum::body::Bytes,
) -> Result<Json<Value>, Failed> {
    let storage = storage_of(&launcher)?;
    let now = launcher.now();
    let asked: Until =
        serde_json::from_slice(&body).map_err(|_| bad_name("say until, and nothing else"))?;
    until_ok(asked.until, now)?;
    apart(move || {
        let what = is_id(&id).then(|| storage.sent_one(&id)).flatten();
        let mut what = what.filter(|what| now < what.until).ok_or_else(not_found)?;
        what.until = asked.until;
        write(&storage.sent().join(&id), &what).map_err(io)?;
        Ok(Json(
            json!({"id": id, "bytes": what.bytes, "until": what.until}),
        ))
    })
    .await
}

/// `DELETE /v1/files/sent/{id}`: for good.
pub(super) async fn end(
    State(launcher): State<Arc<Launcher>>,
    Path(id): Path<String>,
) -> Result<Json<Value>, Failed> {
    let storage = storage_of(&launcher)?;
    let (there, size) = apart(move || {
        let there = is_id(&id) && storage.end_sent(&id).map_err(not_done)?;
        Ok((there, storage.sent_size()))
    })
    .await?;
    launcher.files.set_sent(size);
    match there {
        true => Ok(Json(json!({"deleted": true}))),
        false => Err(not_found()),
    }
}

impl Launcher {
    /// Those whose time is over, and what a cut send left. With the robots'
    /// files off too.
    pub(crate) async fn end_sent(&self) {
        let Some(config) = &self.settings().robot_files_config else {
            return;
        };
        let (storage, now) = (config.storage.clone(), self.now());
        let size = tokio::task::spawn_blocking(move || {
            for (id, what) in storage.sent_ids() {
                let over = match what {
                    Some(what) => now >= what.until,
                    None => storage.cut(&id),
                };
                if !over {
                    continue;
                }
                match storage.end_sent(&id) {
                    Ok(_) => tracing::info!("a shared file whose time was over was deleted"),
                    Err(err) => {
                        tracing::warn!(error = %err, "a shared file whose time is over is still here");
                    }
                }
            }
            storage.sent_size()
        });
        if let Ok(size) = size.await {
            self.files.set_sent(size);
        }
    }
}
