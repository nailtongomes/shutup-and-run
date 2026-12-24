//! The scripts a Windows server already has (0.3.16): `local_scripts`, a
//! folder named at that machine, whose `.py`, `.ps1`, `.cmd`, `.bat` and
//! `.exe` files a job may run by name, `"image": "local:folder/name.bat"`.
//! Off until the key is set, and set only at the machine: a request chooses
//! a script in the folder, never the folder, and nothing outside it, not
//! even through a link. A script runs in its own folder, as a person who
//! opened a terminal there would run it, through the same admission, Job
//! Object, log and history as one fetched from an address.
//!
//! `POST /v1/scripts/fetch` puts a script there from an address the token's
//! holder gives (any one since 0.4.1), and `/undo` puts back the version
//! before it, kept beside the script as `NAME.EXT.bak` (0.4.2; before, in
//! `.previous` inside the folder). Neither touches a script
//! a job is running.

use crate::launcher::Launcher;
use axum::body::Bytes;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::{get, post};
use axum::{Json, Router};
use serde::{Deserialize, Serialize};
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const SCHEME: &str = "local:";
pub const OFF: &str = "LOCAL_SCRIPTS_OFF";
pub const MISSING: &str = "LOCAL_SCRIPTS_MISSING";
/// What these routes refuse with: each has a hint.
pub const CODES: &[&str] = &[
    OFF,
    MISSING,
    IN_USE,
    FETCH_FAILED,
    NOT_KEPT,
    NO_PREVIOUS,
    NOT_ALLOWED,
];
/// A job runs the script: it is not replaced under it.
pub const IN_USE: &str = "SCRIPT_IN_USE";
/// The address did not give the script.
pub const FETCH_FAILED: &str = "SCRIPT_FETCH_FAILED";
/// The folder did not take the file.
pub const NOT_KEPT: &str = "SCRIPT_NOT_WRITTEN";
pub const NO_PREVIOUS: &str = "SCRIPT_NO_PREVIOUS";
/// A server before 0.4.1, which took addresses of its allowlist only.
pub const NOT_ALLOWED: &str = "SCRIPT_NOT_ALLOWED";
/// Where a server before 0.4.2 kept the version before the last fetch, by the
/// same name: still undone from, never written to. The list leaves it out,
/// and no name of a job reaches it: it starts with a dot.
const KEPT: &str = ".previous";
/// The version before the last fetch, beside the script: the person sees it
/// there and deletes it when they want. No job runs it and the list leaves it
/// out: it is no script's extension.
const BACKUP: &str = "bak";
/// A name's parts: the folders below the folder, and the file.
const MAX_PARTS: usize = 8;
/// What the list shows: folders this deep, this many scripts, and at most
/// this many entries looked at.
const LIST_DEPTH: usize = 3;
const LIST_MAX: usize = 500;
const LOOK_MAX: usize = 20_000;

/// A script of the folder, by its checked name.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Script {
    parts: Vec<String>,
    pub extension: String,
}

impl Script {
    fn below(&self, folder: &Path) -> PathBuf {
        self.parts
            .iter()
            .fold(folder.to_path_buf(), |at, part| at.join(part))
    }
}

pub fn is(image: &str) -> bool {
    image.starts_with(SCHEME)
}

/// A folder's or a file's name that says one thing in a path, a command line
/// and a page: letters, digits, spaces and `. _ - ( )`.
fn plain(part: &str) -> bool {
    !part.is_empty()
        && !part.starts_with(['.', ' '])
        && !part.ends_with(['.', ' '])
        && part
            .chars()
            .all(|c| c.is_alphanumeric() || matches!(c, ' ' | '.' | '_' | '-' | '(' | ')'))
}

/// `local:NAME.EXT` or `local:FOLDER/NAME.EXT`.
pub fn parse(image: &str) -> Result<Script, String> {
    let bad = |why: &str| Err(format!("the script's name is invalid: {why}"));
    let Some(name) = image.strip_prefix(SCHEME) else {
        return bad("it starts with local:");
    };
    if image.len() > 512 {
        return bad("it is longer than 512 characters");
    }
    let parts: Vec<String> = name.split('/').map(str::to_string).collect();
    if parts.len() > MAX_PARTS || !parts.iter().all(|part| plain(part)) {
        return bad("folders and a file separated by /, of letters, digits, spaces, '.', '_', '-' and parentheses");
    }
    let extension = parts
        .last()
        .and_then(|file| file.rsplit_once('.'))
        .map(|(_, ext)| ext.to_ascii_lowercase())
        .filter(|ext| crate::native::EXTENSIONS.contains(&ext.as_str()));
    let Some(extension) = extension else {
        return bad("the file ends in .py, .ps1, .cmd, .bat or .exe");
    };
    Ok(Script { parts, extension })
}

/// The value of `local_scripts`: a folder of a drive, by its full path.
pub fn folder(text: &str) -> Result<PathBuf, String> {
    folder_of("local_scripts", text)
}

/// The same for the key `key`.
pub fn folder_of(key: &str, text: &str) -> Result<PathBuf, String> {
    let text = text.trim();
    let drive = text.as_bytes();
    let on_a_drive = drive.len() > 2
        && drive[0].is_ascii_alphabetic()
        && drive[1] == b':'
        && matches!(drive[2], b'\\' | b'/');
    let absolute =
        on_a_drive || (cfg!(not(windows)) && text.starts_with('/') && !text.starts_with("//"));
    let below = text.get(if on_a_drive { 3 } else { 1 }..).unwrap_or("");
    if !absolute
        || below.trim_matches(['\\', '/']).is_empty()
        || text.chars().any(char::is_control)
        || below.split(['\\', '/']).any(|part| part == "..")
    {
        return Err(format!("{key} is the full path of a folder, as C:\\robos\\scripts: not a drive's root, a network share or a path with .."));
    }
    let text = text.trim_end_matches(['\\', '/']);
    Ok(PathBuf::from(if cfg!(windows) {
        text.replace('/', "\\")
    } else {
        text.to_string()
    }))
}

/// The same, for a line pasted in PowerShell inside quotes: a Windows path
/// with nothing in it that could end the quote. The monitor may be on Linux.
pub fn quotable_folder(text: &str) -> Result<String, String> {
    folder(text)?;
    let text = text.trim().trim_end_matches(['\\', '/']);
    let plain = |c: char| c.is_alphanumeric() || " ._-()\\/".contains(c);
    match text.split_once(':') {
        Some((drive, below)) if drive.len() == 1 && below.chars().all(plain) => {
            Ok(text.replace('/', "\\"))
        }
        _ => Err(format!(
            "folder {text:?}: a full path as C:\\robos\\scripts, with letters, digits, spaces and ._-() only"
        )),
    }
}

/// The script's file, if it is one and is in the folder: what its path leads
/// to is looked at, so a link that leads out of the folder is not in it.
pub fn resolve(folder: &Path, script: &Script) -> Result<PathBuf, String> {
    let path = script.below(folder);
    let missing = || {
        format!(
            "no script {} in this machine's folder",
            script.parts.join("/")
        )
    };
    let real = path.canonicalize().map_err(|_| missing())?;
    let inside = folder
        .canonicalize()
        .is_ok_and(|folder| real.starts_with(folder));
    if !inside || !real.is_file() {
        return Err(missing());
    }
    // Not `real`: cmd.exe takes no path of the `\\?\` form.
    Ok(path)
}

#[derive(Debug, Serialize)]
pub struct Listed {
    pub image: String,
    pub name: String,
    pub bytes: u64,
    pub modified_at: Option<i64>,
    /// A fetch replaced it, and `undo` puts the version before back.
    pub previous: bool,
    /// Its newest job here, ended or not (0.4.1).
    #[serde(skip_serializing_if = "Option::is_none")]
    pub last: Option<crate::store::LastRun>,
}

#[derive(Debug, Default, Serialize)]
pub struct Listing {
    pub scripts: Vec<Listed>,
    /// Scripts whose name a request cannot carry.
    pub skipped: usize,
    /// There is more than the list shows.
    pub truncated: bool,
}

/// The scripts of the folder, by name. Links are not followed, and a Python
/// virtual environment's own programs are not listed.
pub fn list(folder: &Path) -> std::io::Result<Listing> {
    let mut out = Listing::default();
    let mut looked = 0usize;
    let mut left = vec![(folder.to_path_buf(), String::new(), 1usize)];
    // The folder itself must be there; one below that cannot be read is not.
    std::fs::read_dir(folder)?;
    while let Some((dir, prefix, depth)) = left.pop() {
        let Ok(entries) = std::fs::read_dir(&dir) else {
            continue;
        };
        for entry in entries.flatten() {
            looked += 1;
            if looked > LOOK_MAX || out.scripts.len() >= LIST_MAX {
                out.truncated = true;
                left.clear();
                break;
            }
            let Ok(meta) = std::fs::symlink_metadata(entry.path()) else {
                continue;
            };
            if crate::temp::is_link(&meta) {
                continue;
            }
            let file = entry.file_name().to_string_lossy().into_owned();
            if meta.is_dir() {
                let skip = file.starts_with(['.', '_'])
                    || file == "node_modules"
                    || entry.path().join("pyvenv.cfg").exists();
                if skip || !plain(&file) {
                    continue;
                }
                if depth < LIST_DEPTH {
                    left.push((entry.path(), format!("{prefix}{file}/"), depth + 1));
                } else {
                    out.truncated = true;
                }
                continue;
            }
            let script = Path::new(&file)
                .extension()
                .and_then(|ext| ext.to_str())
                .is_some_and(|ext| {
                    crate::native::EXTENSIONS.contains(&ext.to_ascii_lowercase().as_str())
                });
            if !script || !meta.is_file() {
                continue;
            }
            let name = format!("{prefix}{file}");
            let image = format!("{SCHEME}{name}");
            let Ok(script) = parse(&image) else {
                out.skipped += 1;
                continue;
            };
            out.scripts.push(Listed {
                image,
                name,
                previous: kept_of(folder, &script).is_some(),
                last: None,
                bytes: meta.len(),
                modified_at: meta
                    .modified()
                    .ok()
                    .and_then(|at| at.duration_since(std::time::UNIX_EPOCH).ok())
                    .map(|at| at.as_secs() as i64),
            });
        }
    }
    out.scripts.sort_by_key(|s| s.name.to_lowercase());
    Ok(out)
}

/// Whether `path` is a file of its own, no link; `None`: nothing is there.
fn own_file(path: &Path) -> Option<bool> {
    std::fs::symlink_metadata(path)
        .ok()
        .map(|meta| meta.is_file() && !crate::temp::is_link(&meta))
}

/// The folder `path` goes in, there and inside the folder after its links.
fn check_parent(folder: &Path, path: &Path) -> Result<(), String> {
    let parent = path.parent().unwrap_or(folder);
    let inside = folder
        .canonicalize()
        .ok()
        .zip(parent.canonicalize().ok())
        .is_some_and(|(folder, parent)| parent.starts_with(folder) && parent.is_dir());
    if inside {
        return Ok(());
    }
    Err(format!("{} is not a folder there", parent.display()))
}

fn beside(path: &Path, suffix: &str) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(format!(".{name}.{suffix}"))
}

/// `NAME.EXT.bak`, beside the script; with `when`, `NAME.EXT.WHEN.bak`.
fn backup_of(path: &Path, when: Option<&str>) -> PathBuf {
    let name = path.file_name().unwrap_or_default().to_string_lossy();
    path.with_file_name(match when {
        Some(when) => format!("{name}.{when}.{BACKUP}"),
        None => format!("{name}.{BACKUP}"),
    })
}

/// The version that `undo` puts back, when one is kept.
fn kept_of(folder: &Path, script: &Script) -> Option<PathBuf> {
    let old = script.below(&folder.join(KEPT));
    [backup_of(&script.below(folder), None), old]
        .into_iter()
        .find(|kept| own_file(kept) == Some(true))
}

/// The time in a backup's name, by the machine's own clock: `20261224-173158`.
fn stamp() -> String {
    let now = crate::status::now_unix();
    let here = now + crate::lending::offset_secs(None, now);
    let (year, month, day) = crate::cron::civil(here.div_euclid(86_400));
    let secs = here.rem_euclid(86_400);
    let (h, m, s) = (secs / 3600, secs / 60 % 60, secs % 60);
    format!("{year:04}{month:02}{day:02}-{h:02}{m:02}{s:02}")
}

/// Whether a dated backup of `path` holds this very content already.
fn dated(path: &Path, body: &[u8]) -> bool {
    let start = format!(
        "{}.",
        path.file_name().unwrap_or_default().to_string_lossy()
    );
    let end = format!(".{BACKUP}");
    let entries = path.parent().and_then(|dir| std::fs::read_dir(dir).ok());
    entries.into_iter().flatten().flatten().any(|entry| {
        let name = entry.file_name().to_string_lossy().into_owned();
        name.len() > start.len() + end.len()
            && name.starts_with(&start)
            && name.ends_with(&end)
            && entry
                .metadata()
                .is_ok_and(|m| m.is_file() && m.len() == body.len() as u64)
            && std::fs::read(entry.path()).is_ok_and(|kept| kept == body)
    })
}

/// Keeps `path` as its `.bak`. One that is there already, from an earlier
/// fetch, takes the time into its name first, unless a dated one is the same:
/// no version kept is lost.
fn back_up(path: &Path, now: &[u8]) -> std::io::Result<PathBuf> {
    let kept = backup_of(path, None);
    match std::fs::read(&kept) {
        Ok(was) if was == now => return Ok(kept),
        Ok(was) if dated(path, &was) => {}
        Ok(_) => {
            let when = stamp();
            let free = (1..1000)
                .map(|n| match n {
                    1 => backup_of(path, Some(&when)),
                    n => backup_of(path, Some(&format!("{when}-{n}"))),
                })
                .find(|name| std::fs::symlink_metadata(name).is_err())
                .ok_or(std::io::ErrorKind::AlreadyExists)?;
            std::fs::rename(&kept, free)?;
        }
        Err(err) if err.kind() == std::io::ErrorKind::NotFound => {}
        Err(err) => return Err(err),
    }
    let part = beside(&kept, "part");
    let done = std::fs::write(&part, now).and_then(|()| std::fs::rename(&part, &kept));
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done.map(|()| kept)
}

/// What a fetch did with the script it brought.
#[derive(Debug, PartialEq)]
struct Put {
    /// `false`: the folder has that very script already, and nothing changed.
    changed: bool,
    /// The file name of the version it replaced.
    kept: Option<String>,
}

/// Puts `body` as the script, keeping the version it replaces. Each file is
/// whole at every moment: it is written beside and renamed.
fn put(folder: &Path, script: &Script, body: &[u8]) -> Result<Put, String> {
    let path = script.below(folder);
    check_parent(folder, &path)?;
    let fail = |what: &Path, err: std::io::Error| format!("{}: {err}", what.display());
    let here = own_file(&path);
    if here == Some(false) {
        return Err(format!("{} is a link or a folder", path.display()));
    }
    let now = match here {
        Some(_) => Some(std::fs::read(&path).map_err(|e| fail(&path, e))?),
        None => None,
    };
    if now.as_deref() == Some(body) {
        return Ok(Put {
            changed: false,
            kept: None,
        });
    }
    let backup = backup_of(&path, None);
    if now.is_some() && own_file(&backup) == Some(false) {
        return Err(format!("{} is a link or a folder", backup.display()));
    }
    let part = beside(&path, "part");
    let done = std::fs::write(&part, body)
        .map_err(|e| fail(&part, e))
        .and_then(|()| {
            let kept = match &now {
                Some(now) => Some(back_up(&path, now).map_err(|e| fail(&backup, e))?),
                None => None,
            };
            std::fs::rename(&part, &path).map_err(|e| fail(&path, e))?;
            Ok(kept)
        });
    if done.is_err() {
        let _ = std::fs::remove_file(&part);
    }
    done.map(|kept| Put {
        changed: true,
        kept: kept.and_then(|k| Some(k.file_name()?.to_string_lossy().into_owned())),
    })
}

/// Swaps the script and its previous version: undone twice, it is as it was.
/// `Ok(false)`: no previous version is kept.
fn swap(folder: &Path, script: &Script) -> Result<bool, String> {
    let path = script.below(folder);
    let Some(kept) = kept_of(folder, script) else {
        return Ok(false);
    };
    check_parent(folder, &kept)?;
    check_parent(folder, &path)?;
    if own_file(&path) == Some(false) {
        return Err(format!("{} is a link or a folder", path.display()));
    }
    let fail = |err: std::io::Error| format!("{}: {err}", path.display());
    let aside = beside(&path, "undo");
    let there = path.exists();
    if there {
        std::fs::rename(&path, &aside).map_err(fail)?;
    }
    if let Err(err) = std::fs::rename(&kept, &path) {
        if there {
            let _ = std::fs::rename(&aside, &path);
        }
        return Err(fail(err));
    }
    if there {
        std::fs::rename(&aside, &kept).map_err(fail)?;
    }
    Ok(true)
}

pub fn api_routes() -> Router<Arc<Launcher>> {
    Router::new()
        .route("/v1/scripts", get(scripts))
        .route("/v1/scripts/fetch", post(fetch))
        .route("/v1/scripts/undo", post(undo))
}

fn answer(status: StatusCode, code: &'static str, error: String) -> Response {
    (status, Json(json!({"error": error, "code": code}))).into_response()
}

fn refused(code: &'static str, error: String) -> Response {
    answer(StatusCode::NOT_FOUND, code, error)
}

fn bad_request(error: String) -> Response {
    (StatusCode::BAD_REQUEST, Json(json!({"error": error}))).into_response()
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Fetch {
    url: String,
    /// `local:FOLDER/NAME.EXT`; without it, the address's file name.
    image: Option<String>,
}

/// `POST /v1/scripts/fetch`: the script of an address, put in the folder
/// now. Any address (0.4.1, the owner's choice): who has the token already
/// chooses what runs here. Asked by a person: it is never fetched again by
/// itself.
async fn fetch(State(launcher): State<Arc<Launcher>>, body: Bytes) -> Response {
    let Some(folder) = launcher.settings().local_scripts.clone() else {
        return refused(OFF, "local_scripts is not set on this machine".into());
    };
    let form: Fetch = match serde_json::from_slice(&body) {
        Ok(form) => form,
        Err(err) => return bad_request(format!("invalid JSON: {err}")),
    };
    let from = match crate::native::AnyUrl::parse(&form.url) {
        Ok(from) => from,
        Err(why) => return bad_request(why),
    };
    let its_own = format!("{SCHEME}{}", from.file());
    let own = parse(&its_own);
    let image = form.image.unwrap_or(its_own);
    let script = match parse(&image) {
        Ok(script) => script,
        Err(why) => return bad_request(why),
    };
    if let Some(own) = own.ok().filter(|own| own.extension != script.extension) {
        return bad_request(format!(
            "the address is a .{} and the name a .{}",
            own.extension, script.extension
        ));
    }
    let body = match crate::native::download(&from).await {
        Ok(body) => body,
        Err(why) => return answer(StatusCode::BAD_GATEWAY, FETCH_FAILED, why),
    };
    let (bytes, sha256) = (body.len(), crate::native::sha256_hex(&body));
    let put = launcher
        .while_script_rests(&image, move || put(&folder, &script, &body))
        .await;
    match put {
        Ok(Some(Ok(Put { changed, kept }))) => {
            tracing::info!(url = %from.shown(), %image, changed, %sha256, "script put in the folder");
            let mut done =
                json!({"image": image, "changed": changed, "bytes": bytes, "sha256": sha256});
            if let Some(kept) = kept {
                done["kept"] = kept.into();
            }
            Json(done).into_response()
        }
        other => not_done(other, &image),
    }
}

#[derive(Deserialize)]
#[serde(deny_unknown_fields)]
struct Undo {
    image: String,
}

/// `POST /v1/scripts/undo`: the version before the last fetch, back in place.
async fn undo(State(launcher): State<Arc<Launcher>>, body: Bytes) -> Response {
    let Some(folder) = launcher.settings().local_scripts.clone() else {
        return refused(OFF, "local_scripts is not set on this machine".into());
    };
    let image = match serde_json::from_slice::<Undo>(&body) {
        Ok(form) => form.image,
        Err(err) => return bad_request(format!("invalid JSON: {err}")),
    };
    let script = match parse(&image) {
        Ok(script) => script,
        Err(why) => return bad_request(why),
    };
    let swapped = launcher
        .while_script_rests(&image, move || swap(&folder, &script))
        .await;
    match swapped {
        Ok(Some(Ok(true))) => {
            tracing::info!(%image, "script put back to its previous version");
            Json(json!({"image": image, "changed": true})).into_response()
        }
        Ok(Some(Ok(false))) => refused(
            NO_PREVIOUS,
            format!("no previous version of {image} is kept"),
        ),
        other => not_done(other, &image),
    }
}

fn not_done<T>(
    done: Result<Option<Result<T, String>>, crate::launcher::LaunchError>,
    image: &str,
) -> Response {
    match done {
        Ok(None) => answer(
            StatusCode::CONFLICT,
            IN_USE,
            format!("a job is running {image}"),
        ),
        Ok(Some(Err(why))) => answer(StatusCode::CONFLICT, NOT_KEPT, why),
        _ => (
            StatusCode::SERVICE_UNAVAILABLE,
            Json(json!({"error": "the job history is unavailable"})),
        )
            .into_response(),
    }
}

/// `GET /v1/scripts`: what the folder has now.
async fn scripts(State(launcher): State<Arc<Launcher>>) -> Response {
    let Some(folder) = launcher.settings().local_scripts.clone() else {
        return refused(OFF, "local_scripts is not set on this machine".into());
    };
    let shown = folder.display().to_string();
    let store = launcher.store().clone();
    let listed = tokio::task::spawn_blocking(move || {
        let mut listing = list(&folder)?;
        // The history is a help here: without it the list is still the list.
        let mut last = store.last_of_images(SCHEME).unwrap_or_default();
        for script in &mut listing.scripts {
            script.last = last.remove(&script.image.to_lowercase());
        }
        std::io::Result::Ok(listing)
    });
    match listed.await {
        Ok(Ok(listing)) => Json(json!({
            "folder": shown,
            "scripts": listing.scripts,
            "skipped": listing.skipped,
            "truncated": listing.truncated,
        }))
        .into_response(),
        _ => refused(
            MISSING,
            format!("{shown} is not a folder this server reads"),
        ),
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    fn temp(tag: &str) -> PathBuf {
        let dir = std::env::temp_dir().join(format!("sar-local-{tag}-{}", std::process::id()));
        let _ = std::fs::remove_dir_all(&dir);
        std::fs::create_dir_all(&dir).unwrap();
        dir
    }

    #[test]
    fn a_name_is_a_script_below_the_folder_and_nothing_else() {
        for good in [
            "local:update.bat",
            "local:rpa/Import notas (2).py",
            "local:ação.PS1",
        ] {
            assert!(parse(good).is_ok(), "{good}");
        }
        assert_eq!(parse("local:a/B.PY").unwrap().extension, "py");
        for bad in [
            "local:",
            "local:x",
            "local:x.txt",
            "local:../x.py",
            "local:a/../x.py",
            "local:/x.py",
            "local:a//x.py",
            "local:a\\x.py",
            "local:C:/x.py",
            "local:x.py:stream.py",
            "local:%TEMP%/x.py",
            "local:x.py#sha256=00",
            "local:x&calc.bat",
            "local:.hidden.py",
            "local:a /x.py",
            "local:x.py ",
            "local:x\n.py",
            "https://scripts.example.com/x.py",
        ] {
            assert!(parse(bad).is_err(), "{bad:?}");
        }
        assert!(parse(&format!("local:{}x.py", "a/".repeat(8))).is_err());
    }

    #[test]
    fn the_folder_is_a_full_path_and_never_a_root_or_a_share() {
        for good in ["C:\\robos\\scripts", "c:/robos/scripts/"] {
            assert!(folder(good).is_ok(), "{good}");
        }
        for bad in [
            "",
            "robos",
            "C:",
            "C:\\",
            "C:/",
            "/",
            "\\\\nas\\robos",
            "//nas/robos",
            "C:\\a\\..\\b",
        ] {
            assert!(folder(bad).is_err(), "{bad:?}");
        }
    }

    #[test]
    fn the_list_has_the_scripts_and_no_link_or_virtual_environment() {
        let dir = temp("list");
        for file in [
            "b.py",
            "A.bat",
            "notes.txt",
            "rpa/run.py",
            "a%b.py",
            "venv/pyvenv.cfg",
            "venv/Scripts/python.exe",
            ".git/hook.py",
            "one/two/three/deep.py",
        ] {
            let path = dir.join(file);
            std::fs::create_dir_all(path.parent().unwrap()).unwrap();
            std::fs::write(path, "x").unwrap();
        }
        let listing = list(&dir).unwrap();
        let names: Vec<&str> = listing.scripts.iter().map(|s| s.name.as_str()).collect();
        assert_eq!(names, ["A.bat", "b.py", "rpa/run.py"]);
        assert_eq!(listing.scripts[2].image, "local:rpa/run.py");
        assert_eq!(listing.scripts[0].bytes, 1);
        assert!(listing.scripts[0].modified_at.is_some());
        assert_eq!((listing.skipped, listing.truncated), (1, true));
        assert!(resolve(&dir, &parse("local:rpa/run.py").unwrap()).is_ok());
        assert!(resolve(&dir, &parse("local:one/two/three/deep.py").unwrap()).is_ok());
        assert!(resolve(&dir, &parse("local:rpa/gone.py").unwrap()).is_err());
        assert!(list(&dir.join("none")).is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn a_fetch_keeps_the_version_before_and_undo_swaps_them() {
        let dir = temp("put");
        std::fs::create_dir_all(dir.join("rpa")).unwrap();
        let script = parse("local:rpa/run.py").unwrap();
        let now = || std::fs::read_to_string(dir.join("rpa/run.py")).unwrap();
        let kept = || list(&dir).unwrap().scripts[0].previous;
        let done = |changed, kept: Option<&str>| {
            Ok(Put {
                changed,
                kept: kept.map(str::to_owned),
            })
        };
        assert_eq!(swap(&dir, &script), Ok(false), "nothing to undo");
        assert_eq!(put(&dir, &script, b"one"), done(true, None));
        assert!(!kept(), "a new script has no version before it");
        assert_eq!(put(&dir, &script, b"two"), done(true, Some("run.py.bak")));
        assert!(kept());
        assert_eq!(std::fs::read(dir.join("rpa/run.py.bak")).unwrap(), b"one");
        // The same script again is no version: undo still goes to "one".
        assert_eq!(put(&dir, &script, b"two"), done(false, None));
        assert_eq!(swap(&dir, &script), Ok(true));
        assert_eq!(now(), "one");
        assert_eq!(swap(&dir, &script), Ok(true));
        assert_eq!(now(), "two");
        // Deleted by hand: undo brings the one kept back.
        std::fs::remove_file(dir.join("rpa/run.py")).unwrap();
        assert_eq!(swap(&dir, &script), Ok(true));
        assert_eq!(now(), "one");
        assert_eq!(list(&dir).unwrap().scripts.len(), 1, "no leftover listed");
        assert_eq!(std::fs::read_dir(dir.join("rpa")).unwrap().count(), 1);
        // A folder that is not there is not made up.
        assert!(put(&dir, &parse("local:new/run.py").unwrap(), b"x").is_err());
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[test]
    fn every_version_a_fetch_replaced_stays_until_a_person_deletes_it() {
        let dir = temp("backups");
        let script = parse("local:run.py").unwrap();
        for body in ["one", "two", "three", "four"] {
            put(&dir, &script, body.as_bytes()).unwrap();
        }
        let mut kept: Vec<(String, String)> = std::fs::read_dir(&dir)
            .unwrap()
            .map(|e| e.unwrap().path())
            .filter(|p| p.extension().is_some_and(|e| e == "bak"))
            .map(|p| {
                let name = p.file_name().unwrap().to_string_lossy().into_owned();
                (std::fs::read_to_string(&p).unwrap(), name)
            })
            .collect();
        kept.sort();
        let bodies: Vec<&str> = kept.iter().map(|(body, _)| body.as_str()).collect();
        assert_eq!(bodies, ["one", "three", "two"]);
        assert_eq!(kept[1].1, "run.py.bak", "the newest keeps the plain name");
        assert!(kept[0].1.starts_with("run.py.2"), "{kept:?}");
        let listing = list(&dir).unwrap();
        assert_eq!((listing.scripts.len(), listing.skipped), (1, 0));
        // Going back and forth between two versions leaves no pile of them.
        for body in ["three", "four", "three", "four"] {
            put(&dir, &script, body.as_bytes()).unwrap();
        }
        assert!(std::fs::read_dir(&dir).unwrap().count() <= 6);
        // What a server before 0.4.2 kept is still undone.
        std::fs::create_dir_all(dir.join(KEPT)).unwrap();
        std::fs::write(dir.join("old.py"), "new").unwrap();
        std::fs::write(dir.join(KEPT).join("old.py"), "old").unwrap();
        assert_eq!(swap(&dir, &parse("local:old.py").unwrap()), Ok(true));
        assert_eq!(std::fs::read(dir.join("old.py")).unwrap(), b"old");
        let _ = std::fs::remove_dir_all(&dir);
    }

    #[cfg(unix)]
    #[test]
    fn a_link_out_of_the_folder_is_not_in_it() {
        let dir = temp("link");
        let inside = dir.join("scripts");
        std::fs::create_dir_all(&inside).unwrap();
        std::fs::write(dir.join("out.py"), "x").unwrap();
        std::os::unix::fs::symlink(dir.join("out.py"), inside.join("in.py")).unwrap();
        std::os::unix::fs::symlink(&dir, inside.join("up")).unwrap();
        assert!(list(&inside).unwrap().scripts.is_empty());
        for name in ["local:in.py", "local:up/out.py"] {
            let script = parse(name).unwrap();
            assert!(resolve(&inside, &script).is_err(), "{name}");
            assert!(put(&inside, &script, b"changed").is_err(), "{name}");
        }
        assert_eq!(std::fs::read(dir.join("out.py")).unwrap(), b"x");
        // Nor does the version kept follow one.
        std::fs::write(inside.join("a.py"), "a").unwrap();
        std::os::unix::fs::symlink(dir.join("out.py"), inside.join("a.py.bak")).unwrap();
        assert!(put(&inside, &parse("local:a.py").unwrap(), b"b").is_err());
        assert_eq!(swap(&inside, &parse("local:a.py").unwrap()), Ok(false));
        assert_eq!(std::fs::read(inside.join("a.py")).unwrap(), b"a");
        assert_eq!(std::fs::read(dir.join("out.py")).unwrap(), b"x");
        let _ = std::fs::remove_dir_all(&dir);
    }
}
