//! The files a Windows server's scripts leave in one folder of the machine
//! (0.4.1), for the owner to take without signing in there.
//!
//! `local_outputs` names that folder, set at the machine only and off by
//! default: with it, whoever holds the server's token reads every file in
//! it. Read only: nothing here writes, renames or deletes. A name is looked
//! at before it is a path, and what the path leads to must be inside the
//! folder, links followed.
//!
//! - `GET /v1/outputs`: the newest files.
//! - `GET /v1/outputs/file?name=FOLDER/NAME.EXT`: one of them.

use crate::launcher::Launcher;
use axum::body::{Body, Bytes};
use axum::extract::{Query, State};
use axum::http::{header, StatusCode};
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::io::Read;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const OFF: &str = "LOCAL_OUTPUTS_OFF";
pub const MISSING: &str = "LOCAL_OUTPUTS_MISSING";
pub const NO_FILE: &str = "OUTPUT_NOT_FOUND";
/// A program has it open, or this user may not read it.
pub const NOT_READ: &str = "OUTPUT_NOT_READ";
pub const TOO_LARGE: &str = "OUTPUT_TOO_LARGE";
pub const CODES: [&str; 5] = [OFF, MISSING, NO_FILE, NOT_READ, TOO_LARGE];

/// The largest file given: a report, a spreadsheet, a zip of notes.
pub const MAX_BYTES: u64 = 100 * 1024 * 1024;
const MAX_PARTS: usize = 8;
const LIST_DEPTH: usize = 4;
const LIST_MAX: usize = 200;
const LOOK_MAX: usize = 20_000;
const CHUNK: usize = 64 * 1024;

/// A file's or a folder's name that Windows takes as itself: no separator,
/// drive, stream, wildcard or device, and nothing hidden (a leading dot).
pub(crate) fn plain(part: &str) -> bool {
    let stem = part.split('.').next().unwrap_or(part).trim_end();
    let device = ["con", "prn", "aux", "nul", "conin$", "conout$"]
        .iter()
        .any(|name| stem.eq_ignore_ascii_case(name))
        || (stem.chars().count() == 4
            && ["com", "lpt"]
                .iter()
                .any(|name| stem.to_ascii_lowercase().starts_with(name)));
    !part.is_empty()
        && part.len() <= 255
        && !device
        && !part.starts_with(['.', ' '])
        && !part.ends_with(['.', ' '])
        && !part
            .chars()
            .any(|c| c.is_control() || "\\/:*?\"<>|".contains(c))
}

fn parts(name: &str) -> Option<Vec<&str>> {
    let parts: Vec<&str> = name.split('/').collect();
    (name.len() <= 1024 && parts.len() <= MAX_PARTS && parts.iter().all(|part| plain(part)))
        .then_some(parts)
}

/// Where the server keeps its config, tokens, history and jobs' secrets, as
/// they really are: nothing in them is listed or given.
fn own_folders(settings: &crate::config::Settings) -> Vec<PathBuf> {
    let beside = |file: &Path| file.parent().map(Path::to_path_buf);
    [
        beside(Path::new(&settings.history_path)),
        settings.config_json.as_deref().and_then(beside),
        Some(settings.secrets_dir.clone()),
    ]
    .into_iter()
    .flatten()
    .filter_map(|dir| dir.canonicalize().ok())
    .collect()
}

fn is_own(own: &[PathBuf], path: &Path) -> bool {
    match path.canonicalize() {
        Ok(real) => own.iter().any(|dir| real.starts_with(dir)),
        Err(_) => true,
    }
}

/// The file of `name`, if it is one, is in the folder and is not the server's.
fn resolve(folder: &Path, name: &str, own: &[PathBuf]) -> Option<PathBuf> {
    let path = parts(name)?
        .iter()
        .fold(folder.to_path_buf(), |at, part| at.join(part));
    let real = path.canonicalize().ok()?;
    let inside = folder
        .canonicalize()
        .is_ok_and(|folder| real.starts_with(folder));
    (inside && real.is_file() && !is_own(own, &real)).then_some(real)
}

#[derive(Debug, Clone, Serialize, PartialEq, Eq)]
pub struct Listed {
    pub name: String,
    pub bytes: u64,
    pub modified_at: Option<i64>,
}

#[derive(Debug, Default)]
pub struct Listing {
    pub files: Vec<Listed>,
    /// Files whose name a request cannot carry.
    pub skipped: usize,
    /// There is more than the list shows.
    pub truncated: bool,
}

/// The newest files of the folder. Links are not followed.
pub fn list(folder: &Path, settings: &crate::config::Settings) -> std::io::Result<Listing> {
    list_but(folder, &own_folders(settings))
}

fn list_but(folder: &Path, own: &[PathBuf]) -> std::io::Result<Listing> {
    let mut out = Listing::default();
    let mut looked = 0usize;
    let mut left = vec![(folder.to_path_buf(), String::new(), 1usize)];
    std::fs::read_dir(folder)?;
    'folders: while let Some((dir, prefix, depth)) = left.pop() {
        if is_own(own, &dir) {
            continue;
        }
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            looked += 1;
            if looked > LOOK_MAX {
                out.truncated = true;
                break 'folders;
            }
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            let file = entry.file_name().to_string_lossy().into_owned();
            if crate::temp::is_link(&meta) || file.starts_with('.') {
                continue;
            }
            if !plain(&file) {
                out.skipped += 1;
            } else if meta.is_dir() {
                if depth < LIST_DEPTH {
                    left.push((entry.path(), format!("{prefix}{file}/"), depth + 1));
                } else {
                    out.truncated = true;
                }
            } else if meta.is_file() {
                out.files.push(Listed {
                    name: format!("{prefix}{file}"),
                    bytes: meta.len(),
                    modified_at: meta
                        .modified()
                        .ok()
                        .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                        .map(|at| at.as_secs() as i64),
                });
            }
        }
    }
    out.files
        .sort_by(|a, b| (b.modified_at, &a.name).cmp(&(a.modified_at, &b.name)));
    out.truncated |= out.files.len() > LIST_MAX;
    out.files.truncate(LIST_MAX);
    Ok(out)
}

pub fn api_routes() -> Router<Arc<Launcher>> {
    Router::new()
        .route("/v1/outputs", get(outputs))
        .route("/v1/outputs/file", get(file))
}

fn refused(status: StatusCode, code: &'static str, error: String) -> Response {
    (status, Json(json!({"error": error, "code": code}))).into_response()
}

fn off() -> Response {
    refused(
        StatusCode::NOT_FOUND,
        OFF,
        "local_outputs is not set on this machine".into(),
    )
}

async fn outputs(State(launcher): State<Arc<Launcher>>) -> Response {
    let Some(folder) = launcher.settings().local_outputs.clone() else {
        return off();
    };
    let shown = folder.display().to_string();
    match tokio::task::spawn_blocking(move || list(&folder, launcher.settings())).await {
        Ok(Ok(found)) => Json(json!({
            "folder": shown,
            "files": found.files,
            "skipped": found.skipped,
            "truncated": found.truncated,
        }))
        .into_response(),
        _ => refused(
            StatusCode::NOT_FOUND,
            MISSING,
            format!("{shown} is not a folder this server reads"),
        ),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Which {
    name: String,
}

async fn file(State(launcher): State<Arc<Launcher>>, Query(which): Query<Which>) -> Response {
    let Some(folder) = launcher.settings().local_outputs.clone() else {
        return off();
    };
    // Opened and measured here, read by a thread of its own: a large file
    // is never whole in memory.
    let opened = tokio::task::spawn_blocking(move || {
        let path = resolve(&folder, &which.name, &own_folders(launcher.settings())).ok_or(None)?;
        let file = std::fs::File::open(path).map_err(Some)?;
        let bytes = file.metadata().map_err(Some)?.len();
        Ok::<_, Option<std::io::Error>>((file, bytes))
    })
    .await;
    let (file, bytes) = match opened {
        Ok(Ok(opened)) => opened,
        Ok(Err(Some(err))) => {
            return refused(
                StatusCode::CONFLICT,
                NOT_READ,
                format!("the file could not be read: {err}"),
            )
        }
        _ => {
            return refused(
                StatusCode::NOT_FOUND,
                NO_FILE,
                "no such file in this machine's folder".into(),
            )
        }
    };
    if bytes > MAX_BYTES {
        return refused(
            StatusCode::PAYLOAD_TOO_LARGE,
            TOO_LARGE,
            format!("the file has {bytes} bytes, and {MAX_BYTES} is the most given"),
        );
    }
    // Its name may be a client's: the log has its size.
    tracing::info!(bytes, "a file of the outputs folder was given");
    stream(file, bytes)
}

/// `bytes` of an open file, as a download that no browser opens by itself.
pub(crate) fn stream(file: std::fs::File, bytes: u64) -> Response {
    let (send, receive) = tokio::sync::mpsc::channel::<std::io::Result<Bytes>>(4);
    tokio::task::spawn_blocking(move || {
        // What it had when it was measured: one that grows meanwhile does
        // not go past the length promised.
        let mut file = file.take(bytes);
        let mut left = bytes;
        while left > 0 {
            let mut chunk = vec![0u8; CHUNK];
            let read = match file.read(&mut chunk) {
                Ok(0) => Err(std::io::ErrorKind::UnexpectedEof.into()),
                Ok(n) => {
                    chunk.truncate(n);
                    left -= n as u64;
                    Ok(Bytes::from(chunk))
                }
                Err(err) if err.kind() == std::io::ErrorKind::Interrupted => continue,
                Err(err) => Err(err),
            };
            let ended = read.is_err();
            if send.blocking_send(read).is_err() || ended {
                break;
            }
        }
    });
    let body = futures_util::stream::unfold(receive, |mut receive| async move {
        receive.recv().await.map(|chunk| (chunk, receive))
    });
    (
        [
            (header::CONTENT_TYPE, "application/octet-stream".to_string()),
            (header::CONTENT_LENGTH, bytes.to_string()),
            (header::CONTENT_DISPOSITION, "attachment".to_string()),
            (header::X_CONTENT_TYPE_OPTIONS, "nosniff".to_string()),
            (header::CACHE_CONTROL, "no-store".to_string()),
        ],
        Body::from_stream(body),
    )
        .into_response()
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn a_name_is_a_file_below_the_folder_and_nothing_else() {
        for good in [
            "report.xlsx",
            "fiscal/notas de março (2).pdf",
            "a & b, 100%.csv",
            "~$draft.xlsx",
            "common.txt",
            "console.log",
        ] {
            assert!(parts(good).is_some(), "{good}");
        }
        for bad in [
            "",
            "..",
            "../x.txt",
            "a/../x.txt",
            "/etc/passwd",
            "C:/x.txt",
            "a\\b.txt",
            "x.txt:stream",
            "nul",
            "CON.txt",
            "com1.log",
            "x.txt.",
            "x.txt ",
            ".hidden",
            "a//b",
            "a\nb",
            "1/2/3/4/5/6/7/8/9",
        ] {
            assert!(parts(bad).is_none(), "{bad:?}");
        }
    }

    #[test]
    fn the_list_is_the_newest_first_and_a_link_leads_nowhere() {
        let base = std::env::temp_dir().join(format!("sar-outputs-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&base);
        let folder = base.join("out");
        std::fs::create_dir_all(folder.join("fiscal")).unwrap();
        std::fs::write(base.join("secret.txt"), "no").unwrap();
        std::fs::write(folder.join("old.csv"), "1").unwrap();
        std::fs::write(folder.join("fiscal/new one.pdf"), "22").unwrap();
        std::fs::write(folder.join(".hidden"), "x").unwrap();
        let old = std::fs::File::options()
            .write(true)
            .open(folder.join("old.csv"))
            .unwrap();
        old.set_modified(std::time::SystemTime::now() - std::time::Duration::from_secs(3600))
            .unwrap();
        #[cfg(unix)]
        {
            std::os::unix::fs::symlink(base.join("secret.txt"), folder.join("link.txt")).unwrap();
            std::os::unix::fs::symlink(&base, folder.join("up")).unwrap();
            assert!(resolve(&folder, "link.txt", &[]).is_none());
            assert!(resolve(&folder, "up/secret.txt", &[]).is_none());
        }
        let found = list_but(&folder, &[]).unwrap();
        let names: Vec<&str> = found.files.iter().map(|f| f.name.as_str()).collect();
        assert_eq!(names, ["fiscal/new one.pdf", "old.csv"]);
        assert_eq!((found.files[0].bytes, found.truncated), (2, false));
        assert!(resolve(&folder, "fiscal/new one.pdf", &[]).is_some());
        assert!(
            resolve(&folder, "fiscal", &[]).is_none(),
            "a folder is no file"
        );
        assert!(list_but(&base.join("none"), &[]).is_err());
        // The server's own folder, however the config led to it.
        let own = [folder.join("fiscal").canonicalize().unwrap()];
        let found = list_but(&folder, &own).unwrap();
        assert_eq!(found.files.len(), 1, "{:?}", found.files);
        assert!(resolve(&folder, "fiscal/new one.pdf", &own).is_none());
        assert!(resolve(&folder, "old.csv", &own).is_some());
        std::fs::remove_dir_all(&base).unwrap();
    }
}
