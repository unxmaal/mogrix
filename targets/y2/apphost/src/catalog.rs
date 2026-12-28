//! Listing the installed apps, for Reborn's menu.

use crate::manifest::{reserved_id, valid_id, Manifest};
use std::ffi::OsStr;
use std::fs::{self, OpenOptions};
use std::io::Read;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Component, Path, PathBuf};

const STATE: &str = "state";
const CURRENT: &str = "current";
const MANIFEST: &str = "app.json";
/// The most bytes an `app.json` may have.
const MAX_MANIFEST: u64 = 8128;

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
    let Ok(entries) = fs::read_dir(root) else {
        return Vec::new();
    };
    let mut found: Vec<Installed> = entries
        .filter_map(Result::ok)
        .filter_map(|entry| one(root, &entry.file_name()))
        .collect();
    found.sort_by(|a, b| {
        a.manifest
            .name
            .to_lowercase()
            .cmp(&b.manifest.name.to_lowercase())
            .then_with(|| a.manifest.id.cmp(&b.manifest.id))
    });
    found
}

/// The app `id` below `root`, if it is whole. No other text than an id finds
/// anything.
pub fn find(root: &Path, id: &str) -> Option<Installed> {
    one(root, OsStr::new(id))
}

/// The app in the folder `name` below `root`, if it is whole.
fn one(root: &Path, name: &OsStr) -> Option<Installed> {
    if name.as_bytes().first() == Some(&b'.') || name == STATE {
        return None;
    }
    let id = name.to_str()?;
    if !valid_id(id) || reserved_id(id) {
        return None;
    }
    let app = root.join(id);
    if !is_real_dir(&app) {
        return None;
    }
    let release = release(&app)?;
    let folder = app.join(&release);
    if !is_real_dir(&folder) {
        return None;
    }
    let manifest = read_manifest(&folder.join(MANIFEST))?;
    if manifest.id != id || format!("{}-{}", manifest.version, manifest.build) != release {
        return None;
    }
    let program = program(&folder, &manifest.exec)?;
    Some(Installed {
        manifest,
        folder,
        program,
    })
}

/// The name of the release that is current in an app's folder.
pub(crate) fn release(app: &Path) -> Option<String> {
    let target = fs::read_link(app.join(CURRENT)).ok()?;
    plain_name(target.as_os_str()).map(str::to_owned)
}

/// Whether `path` is a folder itself, not a link to one.
fn is_real_dir(path: &Path) -> bool {
    fs::symlink_metadata(path).is_ok_and(|m| m.file_type().is_dir())
}

/// `name` as one plain folder name: no `/`, and not starting with a dot.
fn plain_name(name: &OsStr) -> Option<&str> {
    let bytes = name.as_bytes();
    if bytes.is_empty() || bytes[0] == b'.' || bytes.contains(&b'/') {
        return None;
    }
    name.to_str()
}

/// The manifest at `path`, if it is a regular file of at most `MAX_MANIFEST`
/// bytes that parses. Nothing is opened that is not a regular file, and no link
/// is followed.
fn read_manifest(path: &Path) -> Option<Manifest> {
    if !fs::symlink_metadata(path).ok()?.file_type().is_file() {
        return None;
    }
    // O_NONBLOCK keeps a FIFO that appeared since the check from waiting here.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK)
        .open(path)
        .ok()?;
    if !file.metadata().ok()?.file_type().is_file() {
        return None;
    }
    let mut bytes = Vec::new();
    file.take(MAX_MANIFEST + 1).read_to_end(&mut bytes).ok()?;
    if bytes.len() as u64 > MAX_MANIFEST {
        return None;
    }
    Manifest::parse(&bytes).ok()
}

/// The program `exec` in `folder`: a regular file with an execute bit, reached
/// through real folders only.
fn program(folder: &Path, exec: &str) -> Option<PathBuf> {
    let parts: Vec<&OsStr> = Path::new(exec)
        .components()
        .map(|part| match part {
            Component::Normal(name) => Some(name),
            _ => None,
        })
        .collect::<Option<_>>()?;
    let (last, dirs) = parts.split_last()?;
    let mut at = folder.to_path_buf();
    for dir in dirs {
        at.push(dir);
        if !is_real_dir(&at) {
            return None;
        }
    }
    at.push(last);
    let meta = fs::symlink_metadata(&at).ok()?;
    if !meta.file_type().is_file() || meta.permissions().mode() & 0o111 == 0 {
        return None;
    }
    Some(at)
}
