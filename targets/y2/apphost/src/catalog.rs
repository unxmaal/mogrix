//! Listing the installed apps, for Reborn's menu.

use crate::manifest::Manifest;
use std::path::{Path, PathBuf};

/// An app that is installed and whole.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Installed {
    /// The checked manifest, from the app's `app.json`.
    pub manifest: Manifest,
    /// The release folder: `<root>/<id>/<version>-<build>`, never through `current`.
    pub folder: PathBuf,
    /// The program: `folder` joined with `exec`.
    pub program: PathBuf,
}

/// The apps below `root` that are whole, sorted by name ignoring case, then by
/// id. A missing root gives none. An app that is damaged is left out, and the
/// others are still listed.
pub fn installed(root: &Path) -> Vec<Installed> {
    let _ = root;
    todo!()
}
