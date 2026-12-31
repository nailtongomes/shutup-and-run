//! A micro app made from its code (1.6.0, asked for by the owner): Python
//! from a repository of theirs, with no Dockerfile and no image to publish.
//!
//! The panel fetches the code and sends it here (`POST /v1/app-code`), so a
//! server never has a key of GitHub's. It is kept as it came, by its
//! SHA-256, and put in a container of the light image (`crate::quick`),
//! where `start.py` unpacks it, installs what it asks for and starts it:
//! nothing of it is unpacked or run on the machine itself.

use super::{invalid, not_done, Failed, Spec, TOO_LARGE};
use crate::launcher::Launcher;
use axum::extract::{Request, State};
use axum::http::StatusCode;
use axum::Json;
use serde::{Deserialize, Serialize};
use serde_json::{json, Value};
use sha2::{Digest, Sha256};
use std::io::Read;
use std::path::PathBuf;
use std::sync::Arc;
use std::time::Duration;

pub const NOT_FOUND: &str = "APP_CODE_NOT_FOUND";

/// The most a pack may have, and what it may have once opened.
pub(crate) const MOST: usize = 25 << 20;
const MOST_OPEN: u64 = 300 << 20;
/// One that no app took yet waits this long for it.
const WAITS: Duration = Duration::from_secs(3600);
const PACK: &str = "shur-code.tar.gz";
const START: &str = include_str!("start.py");
/// It installs its libraries before it answers.
pub(super) const PATIENCE: u64 = 4;

/// The code an app runs, and where the panel had it from.
#[derive(Clone, Debug, PartialEq, Serialize, Deserialize)]
#[serde(deny_unknown_fields)]
pub(super) struct Code {
    /// The pack's SHA-256.
    pub(super) id: String,
    /// `acme/pdf@main`: for people, never fetched from here.
    #[serde(default)]
    from: String,
    #[serde(default)]
    commit: String,
    /// Where the app is in it, `apps/pdf`: empty for the whole of it.
    #[serde(default, skip_serializing_if = "String::is_empty")]
    folder: String,
}

/// One name of a path in a repository: nothing that climbs out of it.
pub(crate) fn part_ok(text: &str) -> bool {
    !text.is_empty()
        && text.len() <= 100
        && !text.starts_with('.')
        && text
            .bytes()
            .all(|b| b.is_ascii_alphanumeric() || matches!(b, b'.' | b'-' | b'_'))
}

impl Code {
    pub(super) fn env(&self) -> Option<String> {
        (!self.folder.is_empty()).then(|| format!("SHUR_CODE_FOLDER={}", self.folder))
    }

    pub(super) fn check(&self) -> Result<(), Failed> {
        let hex = |text: &str| text.bytes().all(|b| b.is_ascii_hexdigit());
        let fine = self.id.len() == 64
            && hex(&self.id)
            && self.commit.len() <= 64
            && hex(&self.commit)
            && self.folder.len() <= 300
            && (self.folder.is_empty() || self.folder.split('/').all(part_ok))
            && self.from.chars().count() <= 300
            && !self.from.chars().any(char::is_control);
        match fine {
            true => Ok(()),
            false => Err(invalid(
                "code is what POST /v1/app-code answered, with from and commit",
            )),
        }
    }
}

/// The command of its container: `start.py`, and what the person said.
pub(super) fn command(spec: &Spec) -> Option<Vec<String>> {
    spec.code.as_ref()?;
    let start = ["python", "-u", "-c", START].map(String::from);
    let said = spec.command.clone().unwrap_or_default();
    Some(start.into_iter().chain(said).collect())
}

/// The pack as one file of a tar, which is how Docker takes a file.
pub(crate) fn as_tar(pack: &[u8]) -> Vec<u8> {
    let mut head = [0u8; 512];
    let mut put =
        |at: usize, text: &str| head[at..at + text.len()].copy_from_slice(text.as_bytes());
    put(0, PACK);
    put(100, "0000644\0");
    put(108, "0000000\0");
    put(116, "0000000\0");
    put(124, &format!("{:011o}\0", pack.len()));
    put(136, "00000000000\0");
    put(148, "        ");
    put(156, "0");
    put(257, "ustar\u{0}00");
    let sum: u32 = head.iter().map(|b| u32::from(*b)).sum();
    head[148..156].copy_from_slice(format!("{sum:06o}\0 ").as_bytes());
    let mut tar = Vec::with_capacity(pack.len() + 2048);
    tar.extend_from_slice(&head);
    tar.extend_from_slice(pack);
    tar.resize(tar.len().next_multiple_of(512) + 1024, 0);
    tar
}

/// Whether it opens, and to no more than an app may have.
fn opens(pack: &[u8]) -> Result<(), String> {
    let mut open = flate2::read::MultiGzDecoder::new(pack).take(MOST_OPEN + 1);
    match std::io::copy(&mut open, &mut std::io::sink()) {
        Ok(size) if size > MOST_OPEN => Err(format!(
            "it has more than {} once opened",
            crate::resources::human(MOST_OPEN)
        )),
        Ok(_) => Ok(()),
        Err(_) => Err("it is not a .tar.gz".into()),
    }
}

/// Keeps a pack until an app takes it.
pub(super) async fn put(
    State(launcher): State<Arc<Launcher>>,
    request: Request,
) -> Result<Json<Value>, Failed> {
    super::here(&launcher)?;
    let pack = axum::body::to_bytes(request.into_body(), MOST).await;
    let pack = pack.map_err(|_| {
        Failed(
            StatusCode::PAYLOAD_TOO_LARGE,
            TOO_LARGE,
            format!("an app's code has at most {MOST} bytes, packed"),
        )
    })?;
    launcher.sweep_code();
    let folder = launcher.code_folder().map_err(not_done)?;
    let least = launcher.settings().min_free_disk;
    let free = crate::resources::disk_free(&folder).unwrap_or(u64::MAX);
    if free < least.saturating_add(pack.len() as u64) {
        return Err(not_done("the disk of this server is nearly full"));
    }
    let bytes = pack.len();
    let kept = tokio::task::spawn_blocking(move || {
        opens(&pack).map_err(invalid)?;
        let id: String = Sha256::digest(&pack)
            .iter()
            .map(|b| format!("{b:02x}"))
            .collect();
        let part = folder.join(format!("{}.part", crate::launcher::random_id()));
        std::fs::write(&part, &pack)
            .and_then(|()| std::fs::rename(&part, folder.join(&id)))
            .map_err(|err| {
                let _ = std::fs::remove_file(&part);
                not_done(err)
            })?;
        Ok::<_, Failed>(id)
    });
    let id = kept.await.map_err(not_done)??;
    Ok(Json(json!({"id": id, "bytes": bytes})))
}

impl Launcher {
    /// Where the packs are, entered by this service only.
    fn code_folder(&self) -> std::io::Result<PathBuf> {
        let storage = self.storage()?;
        storage.ready()?;
        let folder = storage.dir.join("app-code");
        std::fs::create_dir_all(&folder)?;
        crate::robotfiles::Dir::open(&folder)?.mode(0o700)?;
        Ok(folder)
    }

    /// Whether an app's code is here to start it.
    pub(super) fn has_code(&self, code: &Code) -> Result<(), Failed> {
        code.check()?;
        let there = self.code_folder().map(|folder| folder.join(&code.id));
        match there.is_ok_and(|pack| pack.is_file()) {
            true => Ok(()),
            false => Err(super::conflict(
                NOT_FOUND,
                "this code is not on the server: send it again",
            )),
        }
    }

    pub(super) async fn code_of(&self, spec: &Spec) -> std::io::Result<Option<Vec<u8>>> {
        let Some(code) = &spec.code else {
            return Ok(None);
        };
        tokio::fs::read(self.code_folder()?.join(&code.id))
            .await
            .map(Some)
    }

    /// Packs of no app, once they waited: a version that was replaced, one
    /// that was sent and never asked for.
    pub(super) fn sweep_code(&self) {
        let used: std::collections::HashSet<String> = {
            let all = self.apps.all.lock().expect("apps");
            // One removed may be wanted back.
            let removed = self.apps.removed.lock().expect("apps");
            // And so may the version before.
            let apps = all.values().chain(removed.values());
            let specs = apps.flat_map(|app| app.specs());
            let codes = specs.filter_map(|spec| spec.code.as_ref());
            codes.map(|code| code.id.clone()).collect()
        };
        let Ok(all) = self.code_folder().and_then(std::fs::read_dir) else {
            return;
        };
        for pack in all.flatten() {
            let name = pack.file_name().to_string_lossy().into_owned();
            let age = pack.metadata().and_then(|m| m.modified()).ok();
            let old = age.is_some_and(|at| at.elapsed().is_ok_and(|age| age > WAITS));
            if old && !used.contains(&name) {
                let _ = std::fs::remove_file(pack.path());
            }
        }
    }
}

#[cfg(test)]
mod tests {
    use super::*;

    #[test]
    fn the_tar_docker_gets_has_the_pack_whole() {
        let pack = vec![7u8; 1000];
        let tar = as_tar(&pack);
        assert_eq!(tar.len() % 512, 0);
        assert_eq!(&tar[512..1512], &pack[..]);
        let said: u32 =
            u32::from_str_radix(std::str::from_utf8(&tar[148..154]).unwrap(), 8).unwrap();
        let mut head = tar[..512].to_vec();
        head[148..156].fill(b' ');
        assert_eq!(head.iter().map(|b| u32::from(*b)).sum::<u32>(), said);
    }

    #[test]
    fn a_pack_that_does_not_open_or_opens_to_too_much_is_refused() {
        use std::io::Write;
        assert!(opens(b"not a pack").is_err());
        let gz = |size: u64| {
            let mut out = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::fast());
            let block = vec![0u8; 1 << 20];
            for _ in 0..size >> 20 {
                out.write_all(&block).unwrap();
            }
            out.finish().unwrap()
        };
        assert!(opens(&gz(1 << 20)).is_ok());
        let bomb = gz(MOST_OPEN + (1 << 20));
        assert!(bomb.len() < MOST);
        assert!(opens(&bomb).unwrap_err().contains("more than"));
    }
}
