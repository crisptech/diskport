//! Mac and Linux: a folder is read with readdir and each entry with lstat; what a file takes is its blocks. Another
//! file system mounted inside the folder is shown but not read (as a link to another place is).

use super::*;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// A folder's path.
pub type Place = PathBuf;

/// Unix keeps time from 1970 in seconds, the tree in 100 ns from 1601.
fn filetime(m: &std::fs::Metadata) -> u64 {
    ((m.mtime() + 11_644_473_600).max(0) as u64) * 10_000_000 + m.mtime_nsec().max(0) as u64 / 100
}

/// An inode's number is its own only within its file system.
fn id(m: &std::fs::Metadata) -> u64 {
    m.ino().wrapping_add(m.dev().wrapping_mul(0x9E37_79B9_7F4A_7C15))
}

/// The path as given, and the folder to list.
pub fn root(path: &str) -> (String, Place) {
    (path.to_string(), PathBuf::from(path))
}

pub fn cluster_of(path: &str) -> u64 {
    std::fs::metadata(path).map_or(4096, |m| m.blksize().clamp(512, 1 << 20))
}

/// A hard link's names all read the same record here: nothing to read again.
pub fn fresh(_: &Scan, _: &str) -> Option<(u64, u64)> {
    None
}

/// A folder's entries (None: it can't be listed).
pub fn list(scan: &Scan, path: &Path, _: &mut [u64]) -> Option<Vec<Row>> {
    let here = std::fs::metadata(path).ok()?.dev();
    let mut rows = Vec::new();
    for entry in std::fs::read_dir(path).ok()? {
        // (an entry gone since, or one that can't be read, is an error counted; the rest goes on)
        let Some((e, m)) = entry.ok().and_then(|e| e.metadata().ok().map(|m| (e, m))) else {
            scan.errors.fetch_add(1, Ordering::Relaxed);
            continue;
        };
        let name = e.file_name().to_string_lossy().into_owned();
        let (id, mtime, kind) = (id(&m), filetime(&m), m.file_type());
        rows.push(if kind.is_dir() && m.dev() == here {
            Row { name, path: Some(e.path()), logical: 0, on_disk: 0, attrs: ATTR_DIRECTORY, id, mtime }
        } else if kind.is_dir() || kind.is_symlink() {
            Row { name, path: None, logical: 0, on_disk: 0, attrs: FLAG_LINK | if kind.is_dir() { ATTR_DIRECTORY } else { 0 }, id, mtime }
        } else {
            let size = if kind.is_file() { m.len() } else { 0 }; // (a device or a socket holds nothing)
            Row { name, path: None, logical: size, on_disk: m.blocks() * 512, attrs: 0, id, mtime }
        });
    }
    Some(rows)
}
