//! Finding the `.run` files that wait in storage to be installed.

use crate::manifest::Manifest;
use std::path::{Path, PathBuf};

/// The storage folders of the player.
pub const STORAGE: [&str; 2] = ["/media/internal", "/media/sd"];
/// The most files `waiting` gives.
pub const MAX_WAITING: usize = 50;
/// The most files `waiting` opens and checks.
pub const MAX_CHECKED: usize = 100;
/// The most folder entries `waiting` reads of a storage folder, and then again
/// of the `Apps` folders in it.
pub const MAX_ENTRIES: usize = 10_000;

/// What is known of a waiting file.
#[derive(Debug, Clone, PartialEq, Eq)]
pub enum Trust {
    /// The player's key signed this manifest.
    Trusted(Manifest),
    /// It cannot be installed. Nothing the file says of itself may be shown.
    Untrusted,
}

/// A `.run` file that waits to be installed.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Waiting {
    pub path: PathBuf,
    /// The length of the file in bytes.
    pub size: u64,
    pub trust: Trust,
}

impl Waiting {
    /// What to call it: the manifest's name, or else the file's name.
    pub fn name(&self) -> String {
        todo!()
    }

    /// The file's name, made safe to show.
    pub fn file_name(&self) -> String {
        todo!()
    }
}

/// The `.run` files in the `Apps` folders of the storage folders `roots`.
pub fn waiting(roots: &[&Path], key: &Path) -> Vec<Waiting> {
    let _ = (roots, key);
    todo!()
}
