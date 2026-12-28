//! Finds the documents in the storage that an app can be handed.

use crate::manifest::Opens;
use std::fs::File;
use std::io;
use std::path::PathBuf;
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

pub fn list(_storage: &[PathBuf], _opens: &Opens) -> Vec<Entry> {
    todo!()
}

pub fn open(_entry: &Entry) -> io::Result<File> {
    todo!()
}
