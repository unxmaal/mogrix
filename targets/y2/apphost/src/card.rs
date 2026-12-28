//! What an app may see of the SD card: its folders and regular files, to read.
//!
//! The card can be slow or not answer at all, and everything here waits for it.
//! Nothing stays open between two calls, so that nothing here keeps the card from
//! being unmounted.

use std::fs::File;
use std::path::PathBuf;

/// The most entries in one `Page`.
pub const MAX_ENTRIES: usize = 1000;
/// The most parts of a path.
pub const MAX_PARTS: usize = 8;

/// The card that is there now.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Card {
    /// What the app knows it by.
    pub id: String,
    /// Where it is mounted.
    pub root: PathBuf,
    /// The number of that mount, if it is known. In its absence whatever is at
    /// `root` counts as the card.
    pub mount: Option<u64>,
}

/// Why the app is not given what it asked for.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Trouble {
    NoCard,
    OtherCard,
    NotFound,
    NotAFile,
    NotAFolder,
    /// More files are open than there may be.
    TooMany,
    BadRequest,
    Io,
}

#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Kind {
    Folder,
    File,
}

/// A folder or a file in a folder.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Entry {
    pub name: String,
    pub kind: Kind,
    /// In bytes. 0 for a folder.
    pub size: u64,
    /// In seconds since 1970.
    pub modified: i64,
}

/// A part of a folder, in the order of the bytes of the names.
#[derive(Debug, Clone, Default, PartialEq, Eq)]
pub struct Page {
    pub entries: Vec<Entry>,
    /// There are others after these.
    pub more: bool,
    /// How many entries of the whole folder are never listed: names that are not
    /// UTF-8, and what is neither a folder nor a regular file.
    pub left_out: usize,
}

impl Card {
    /// The entries of a folder whose names come after `after`, as many as `fits`
    /// takes in turn. Given up as `NoCard` once `wanted` says no.
    ///
    /// The whole folder is read for each page, but only the names of one page are
    /// kept meanwhile.
    pub fn list(
        &self,
        _path: &str,
        _after: &str,
        _fits: &mut dyn FnMut(&Entry) -> bool,
        _wanted: &dyn Fn() -> bool,
    ) -> Result<Page, Trouble> {
        todo!()
    }

    /// A regular file, open for reading alone. Nothing else is ever opened, so
    /// that a pipe or a device neither blocks nor notices.
    pub fn open(&self, _path: &str) -> Result<File, Trouble> {
        todo!()
    }
}

/// An id that is always the same for this name and does not show it.
pub fn opaque_id(_name: &str) -> String {
    todo!()
}
