//! A folder as one zip, for a person to download: a micro app's
//! (`crate::apps`) and, since 1.8.0, a robot's (`crate::robotfiles`). What is
//! in it was written by a container that may be root: it is read through
//! [`Dir`], which follows no link.

use crate::robotfiles::Dir;
use std::fs::File;
use std::io::{Read, Seek, SeekFrom, Write};

/// A zip with no 64-bit part, which every system opens.
pub(crate) const MOST_ZIPPED: u64 = 4 * 1000 * 1000 * 1000;
/// In the zip, what did not go in it; and in the answer, how many.
const LIST: &str = "NOT-IN-THIS-COPY.txt";
pub(crate) const MISSED: &str = "x-shur-missed";

pub(crate) fn lengths(dir: &Dir) -> u64 {
    let mut all = 0u64;
    dir.walk(&mut |_, _, _, meta| {
        if meta.is_file() {
            all = all.saturating_add(meta.len());
        }
        true
    });
    all
}

/// Copies as they are, with nothing pressed: the app waits meanwhile. How
/// many did not go, which [`LIST`] names.
pub(crate) fn zip(top: &Dir, to: &std::path::Path) -> std::io::Result<u64> {
    let mut zip = Zip::new(File::create_new(to)?);
    let mut missed: Vec<String> = Vec::new();
    let mut left: Vec<Vec<String>> = vec![Vec::new()];
    while let Some(way) = left.pop() {
        let below = |name: &str| {
            let parts = way.iter().map(String::as_str);
            parts.chain([name]).collect::<Vec<_>>().join("/")
        };
        let dir = way
            .iter()
            .try_fold(top.sub(".")?, |dir, part| dir.sub(part));
        let Ok(dir) = dir else {
            missed.push(way.join("/"));
            continue;
        };
        for name in dir.names()? {
            let Some(text) = name.to_str() else {
                missed.push(below(&name.to_string_lossy()));
                continue;
            };
            let meta = std::fs::symlink_metadata(dir.at().join(&name));
            if meta.is_ok_and(|meta| meta.is_dir()) {
                let mut way = way.clone();
                way.push(text.to_string());
                left.push(way);
                continue;
            }
            // A link, a pipe or a socket is not a file of its.
            match dir.file(text) {
                Ok(file) => zip.add(&below(text), file)?,
                Err(_) => missed.push(below(text)),
            }
        }
    }
    if !missed.is_empty() {
        let list = missed.join("\n");
        let said = format!("Not in this copy: links, or what could not be read.\n\n{list}\n");
        zip.add(LIST, said.as_bytes())?;
    }
    zip.end()?;
    Ok(missed.len() as u64)
}

fn too_many() -> std::io::Error {
    std::io::Error::other("too many or too large files for one zip")
}

struct Zip {
    out: std::io::BufWriter<File>,
    central: Vec<u8>,
    count: u16,
    at: u64,
}

impl Zip {
    fn new(file: File) -> Self {
        Self {
            out: std::io::BufWriter::new(file),
            central: Vec::new(),
            count: 0,
            at: 0,
        }
    }

    fn add(&mut self, path: &str, from: impl Read) -> std::io::Result<()> {
        let start = u32::try_from(self.at).map_err(|_| too_many())?;
        let length = u16::try_from(path.len()).map_err(|_| too_many())?;
        self.count = self.count.checked_add(1).ok_or_else(too_many)?;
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
        let out = &mut self.out;
        out.write_all(b"PK\x03\x04")?;
        out.write_all(&head(0, 0))?;
        out.write_all(path.as_bytes())?;
        let mut crc = flate2::Crc::new();
        // One more than fits, so that a longer one fails and is not cut.
        let mut from = from.take(MOST_ZIPPED + 1);
        let mut chunk = vec![0u8; 256 * 1024];
        let mut size = 0u64;
        loop {
            let read = from.read(&mut chunk)?;
            if read == 0 {
                break;
            }
            size += read as u64;
            crc.update(&chunk[..read]);
            out.write_all(&chunk[..read])?;
        }
        let size = match size {
            size if size > MOST_ZIPPED => return Err(too_many()),
            size => size as u32,
        };
        out.seek(SeekFrom::Start(self.at + 4))?;
        out.write_all(&head(crc.sum(), size))?;
        self.at = out.seek(SeekFrom::End(0))?;
        let central = &mut self.central;
        central.extend(b"PK\x01\x02");
        central.extend(20u16.to_le_bytes());
        central.extend(head(crc.sum(), size));
        // No comment, disk 0, no attributes, and where it starts.
        central.extend([0u8; 10]);
        central.extend(start.to_le_bytes());
        central.extend(path.as_bytes());
        Ok(())
    }

    fn end(mut self) -> std::io::Result<()> {
        let start = u32::try_from(self.at).map_err(|_| too_many())?;
        let out = &mut self.out;
        out.write_all(&self.central)?;
        out.write_all(b"PK\x05\x06\0\0\0\0")?;
        out.write_all(&self.count.to_le_bytes())?;
        out.write_all(&self.count.to_le_bytes())?;
        out.write_all(&(self.central.len() as u32).to_le_bytes())?;
        out.write_all(&start.to_le_bytes())?;
        out.write_all(&[0, 0])?;
        out.flush()
    }
}
