//! Finds the documents in the storage that an app can be handed.
//!
//! What is copied onto the player over USB is for root alone, so an app is
//! handed the one file that was chosen, open for reading. A storage can be slow
//! or not answer at all, and everything here waits for it.

use crate::manifest::Opens;
use crate::sys;
use std::fs::{self, File, OpenOptions};
use std::io;
use std::os::fd::AsFd;
use std::os::unix::fs::OpenOptionsExt;
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The most documents that are listed.
pub const MAX_ENTRIES: usize = 1000;

/// A document as it was found in the storage.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    /// The one of the storage folders that it is in.
    pub storage: PathBuf,
    pub path: PathBuf,
    /// The last part of `path`.
    pub name: String,
    pub size: u64,
    pub modified: SystemTime,
}

/// The documents in the folder of `opens` in each of `storage`, without those
/// in folders in it, links, and names that start with a dot, which macOS leaves
/// beside each file. Sorted by name without regard to case, and then in the
/// order of `storage`; only the first `MAX_ENTRIES` are given.
///
/// None of them is opened. What cannot be read is left out.
pub fn list(storage: &[PathBuf], opens: &Opens) -> Vec<Entry> {
    let mut found = Vec::new();
    for (place, root) in storage.iter().enumerate() {
        for folder in folders(root, &opens.folder) {
            for (name, path) in children(&folder) {
                if !name.starts_with('.') && opens.accepts(&name) {
                    // The path only for names that differ in nothing but case.
                    found.push(((name.to_lowercase(), place, path), root, name));
                }
            }
        }
    }
    found.sort();
    found
        .into_iter()
        .filter_map(|((_, _, path), root, name)| {
            let about = fs::symlink_metadata(&path).ok()?;
            Some(Entry {
                storage: root.clone(),
                size: about.is_file().then_some(about.len())?,
                modified: about.modified().ok()?,
                path,
                name,
            })
        })
        .take(MAX_ENTRIES)
        .collect()
}

/// Opens a document for reading, if it is still a regular file.
pub fn open(entry: &Entry) -> io::Result<File> {
    let file = OpenOptions::new()
        .read(true)
        // Not to wait for a writer if it is a pipe.
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
        .open(&entry.path)?;
    if file.metadata()?.is_file() {
        Ok(file)
    } else {
        let why = "the document is not a regular file";
        Err(io::Error::new(io::ErrorKind::InvalidInput, why))
    }
}

/// Whether an app can be handed this: a regular file that is open for reading
/// and nothing else.
pub(crate) fn is_read_only_file(file: &File) -> io::Result<bool> {
    let access = sys::access(file.as_fd())?;
    Ok(file.metadata()?.is_file() && access == Some(libc::O_RDONLY))
}

/// The folders in `root` with this name in any case, as FAT would find it. Where
/// case counts there can be more than one.
fn folders(root: &Path, name: &str) -> Vec<PathBuf> {
    children(root)
        .filter(|(found, _)| found.eq_ignore_ascii_case(name))
        .map(|(_, path)| path)
        .filter(|path| fs::symlink_metadata(path).is_ok_and(|about| about.is_dir()))
        .collect()
}

/// What is in a folder, by name, as far as it can be read.
fn children(folder: &Path) -> impl Iterator<Item = (String, PathBuf)> {
    fs::read_dir(folder)
        .into_iter()
        .flatten()
        .flatten()
        .filter_map(|child| Some((child.file_name().into_string().ok()?, child.path())))
}
