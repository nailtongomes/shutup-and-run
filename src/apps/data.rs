//! A micro app's own folder: `/data` in its container, `apps/NAME` beside the
//! robots' folders on the machine (`src/robotfiles.rs`, whose rules of links
//! hold here: what is inside was written by a container that may be root).

use super::{conflict, container, find, not_done, Failed, DATA_NOT_READ};
use crate::launcher::Launcher;
use crate::robotfiles::Dir;
use axum::extract::{Path, State};
use axum::http::{header, HeaderValue};
use axum::response::Response;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};
use std::path::PathBuf;
use std::sync::Arc;

/// A zip with no 64-bit part, which every system opens.
const MOST_ZIPPED: u64 = 4 * 1000 * 1000 * 1000;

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

    /// Out of the way at once; its blocks go after the answer.
    pub(super) async fn forget_data(&self, name: &str) -> Result<(), Failed> {
        let storage = self.storage().map_err(not_done)?;
        let from = self.data_folder(name).map_err(not_done)?;
        let to = storage.trash().join(crate::launcher::random_id());
        match std::fs::rename(&from, &to) {
            Ok(()) => {}
            Err(err) if err.kind() == std::io::ErrorKind::NotFound => return Ok(()),
            Err(err) => return Err(not_done(err)),
        }
        tokio::task::spawn_blocking(move || crate::robotfiles::discard(&to));
        Ok(())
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
    launcher.measure_app(&name).await;
    let size = launcher.apps.look(&name).data.unwrap_or_default().bytes;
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
        let made = zip(&folder, &to);
        // Open, it is read to the end; its name is of no more use.
        let opened = made.and_then(|()| File::open(&to));
        let _ = std::fs::remove_file(&to);
        opened
    })
    .await;
    if still {
        if let Err(err) = launcher.runtime().app_pause(&id, false).await {
            tracing::warn!(app = %name, error = %err, "micro app: did not go on after the copy");
        }
    }
    let file = copied
        .map_err(not_done)?
        .map_err(|err| not_read(err.to_string()))?;
    let bytes = file.metadata().map_err(not_done)?.len();
    tracing::info!(app = %name, bytes, "micro app: its folder was given");
    let mut answer = crate::outputs::stream(file, bytes);
    let headers = answer.headers_mut();
    headers.insert(
        header::CONTENT_TYPE,
        HeaderValue::from_static("application/zip"),
    );
    if let Ok(value) = HeaderValue::from_str(&format!("attachment; filename=\"{name}.zip\"")) {
        headers.insert(header::CONTENT_DISPOSITION, value);
    }
    Ok(answer)
}

/// Copies as they are, with nothing pressed: the app waits meanwhile.
fn zip(folder: &std::path::Path, to: &std::path::Path) -> std::io::Result<()> {
    let mut out = std::io::BufWriter::new(File::create_new(to)?);
    let mut central: Vec<u8> = Vec::new();
    let mut count = 0u16;
    let mut at = 0u64;
    let mut left: Vec<Vec<String>> = vec![Vec::new()];
    let top = Dir::open(folder)?;
    while let Some(way) = left.pop() {
        let dir = way
            .iter()
            .try_fold(top.sub(".")?, |dir, part| dir.sub(part));
        let Ok(dir) = dir else { continue };
        for name in dir.texts()? {
            let Ok(meta) = std::fs::symlink_metadata(dir.at().join(&name)) else {
                continue;
            };
            let mut path = way.clone();
            path.push(name.clone());
            if meta.is_dir() {
                left.push(path);
                continue;
            }
            // A link, a pipe or a socket is not a file of its.
            let Ok(file) = dir.file(&name) else { continue };
            let path = path.join("/");
            let too_many = || std::io::Error::other("too many or too large files for one zip");
            let start = u32::try_from(at).map_err(|_| too_many())?;
            let length = u16::try_from(path.len()).map_err(|_| too_many())?;
            count = count.checked_add(1).ok_or_else(too_many)?;
            let head = |crc: u32, size: u32| {
                let mut fields = Vec::with_capacity(26);
                // Version 2.0, names in UTF-8, stored, 1980-01-01.
                for field in [20u16, 0x0800, 0, 0, 0x21] {
                    fields.extend(field.to_le_bytes());
                }
                for field in [crc, size, size] {
                    fields.extend(field.to_le_bytes());
                }
                fields.extend(length.to_le_bytes());
                fields.extend(0u16.to_le_bytes());
                fields
            };
            out.write_all(b"PK\x03\x04")?;
            out.write_all(&head(0, 0))?;
            out.write_all(path.as_bytes())?;
            let mut crc = flate2::Crc::new();
            let mut file = file.take(MOST_ZIPPED);
            let mut chunk = vec![0u8; 256 * 1024];
            loop {
                let read = file.read(&mut chunk)?;
                if read == 0 {
                    break;
                }
                crc.update(&chunk[..read]);
                out.write_all(&chunk[..read])?;
            }
            let end = out.stream_position()?;
            let size = end - at - 30 - u64::from(length);
            let size = u32::try_from(size).map_err(|_| too_many())?;
            out.seek(SeekFrom::Start(at + 4))?;
            out.write_all(&head(crc.sum(), size))?;
            out.seek(SeekFrom::Start(end))?;
            central.extend(b"PK\x01\x02");
            central.extend(20u16.to_le_bytes());
            central.extend(head(crc.sum(), size));
            // No comment, disk 0, no attributes, and where it starts.
            central.extend([0u8; 10]);
            central.extend(start.to_le_bytes());
            central.extend(path.as_bytes());
            at = end;
        }
    }
    let start = u32::try_from(at).map_err(|_| std::io::Error::other("too large for one zip"))?;
    out.write_all(&central)?;
    out.write_all(b"PK\x05\x06\0\0\0\0")?;
    out.write_all(&count.to_le_bytes())?;
    out.write_all(&count.to_le_bytes())?;
    out.write_all(&(central.len() as u32).to_le_bytes())?;
    out.write_all(&start.to_le_bytes())?;
    out.write_all(&[0, 0])?;
    out.flush()
}
