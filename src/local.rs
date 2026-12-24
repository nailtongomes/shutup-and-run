//! The scripts a Windows server already has (0.3.16): `local_scripts`, a
//! folder named at that machine, whose `.py`, `.ps1`, `.cmd`, `.bat` and
//! `.exe` files a job may run by name, `"image": "local:folder/name.bat"`.
//! Off until the key is set, and set only at the machine: a request chooses
//! a script in the folder, never the folder, and nothing outside it, not
//! even through a link. A script runs in its own folder, as a person who
//! opened a terminal there would run it, through the same admission, Job
//! Object, log and history as one fetched from an address.

use crate::launcher::Launcher;
use axum::extract::State;
use axum::http::StatusCode;
use axum::response::{IntoResponse, Response};
use axum::routing::get;
use axum::{Json, Router};
use serde::Serialize;
use serde_json::json;
use std::path::{Path, PathBuf};
use std::sync::Arc;

pub const SCHEME: &str = "local:";
pub const OFF: &str = "LOCAL_SCRIPTS_OFF";
pub const MISSING: &str = "LOCAL_SCRIPTS_MISSING";
/// What these routes refuse with: each has a hint.
pub const CODES: &[&str] = &[OFF, MISSING];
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
        return Err("local_scripts is the full path of a folder, as C:\\robos\\scripts: not a drive's root, a network share or a path with ..".into());
    }
    let text = text.trim_end_matches(['\\', '/']);
    Ok(PathBuf::from(if cfg!(windows) {
        text.replace('/', "\\")
    } else {
        text.to_string()
    }))
}

/// The script's file, if it is one and is in the folder: what its path leads
/// to is looked at, so a link that leads out of the folder is not in it.
pub fn resolve(folder: &Path, script: &Script) -> Result<PathBuf, String> {
    let path = script
        .parts
        .iter()
        .fold(folder.to_path_buf(), |at, part| at.join(part));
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
            if parse(&image).is_err() {
                out.skipped += 1;
                continue;
            }
            out.scripts.push(Listed {
                image,
                name,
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

pub fn api_routes() -> Router<Arc<Launcher>> {
    Router::new().route("/v1/scripts", get(scripts))
}

fn refused(code: &'static str, error: String) -> Response {
    (
        StatusCode::NOT_FOUND,
        Json(json!({"error": error, "code": code})),
    )
        .into_response()
}

/// `GET /v1/scripts`: what the folder has now.
async fn scripts(State(launcher): State<Arc<Launcher>>) -> Response {
    let Some(folder) = launcher.settings().local_scripts.clone() else {
        return refused(OFF, "local_scripts is not set on this machine".into());
    };
    let shown = folder.display().to_string();
    match tokio::task::spawn_blocking(move || list(&folder)).await {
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
            assert!(resolve(&inside, &parse(name).unwrap()).is_err(), "{name}");
        }
        let _ = std::fs::remove_dir_all(&dir);
    }
}
