//! Finding the `.run` files that wait in storage to be installed.

use crate::bundle::{Bundle, BundleError, HEADER_LEN};
use crate::manifest::Manifest;
use std::ffi::OsStr;
use std::fs::{self, DirEntry};
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::MetadataExt;
use std::path::{Path, PathBuf};

/// The storage folders of the player, as a computer sees them over USB: its
/// "Internal Storage" is the folder `music`, not the whole volume.
pub const STORAGE: [&str; 2] = ["/media/internal/music", "/media/sd"];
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
    /// The key did not sign it. Nothing the file says of itself may be shown.
    Untrusted,
    /// The player's key signed it, for a later version of the player.
    Newer,
    /// The player's key signed it, but it cannot be installed here.
    Unfit,
    /// The player is not allowed to read the file, so nothing is known of it.
    Unreadable,
    /// The check could not be done. As `Untrusted`, until it can be.
    Unchecked,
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
        match &self.trust {
            Trust::Trusted(manifest) => manifest.name.clone(),
            _ => self.file_name(),
        }
    }

    /// The file's name, made safe to show.
    pub fn file_name(&self) -> String {
        let name = self.path.file_name().unwrap_or_default();
        name.to_string_lossy()
            .chars()
            .map(|c| if hides_text(c) { '\u{fffd}' } else { c })
            .collect()
    }

    fn version(&self) -> &str {
        match &self.trust {
            Trust::Trusted(manifest) => &manifest.version,
            _ => "",
        }
    }
}

/// A control character, or one that changes the direction of the text.
fn hides_text(c: char) -> bool {
    c.is_control()
        || matches!(c, '\u{61c}' | '\u{200e}' | '\u{200f}' | '\u{2028}'..='\u{202e}' | '\u{2066}'..='\u{2069}')
}

/// The `.run` files that lie directly in the `Apps` folders of the storage
/// folders `roots`, sorted by name ignoring case, then by version as text (none
/// if the file is not trusted), then by path. The payloads are not read.
///
/// `Apps` and `.run` are matched without regard to case. Only regular files
/// whose names do not start with a dot count. A file that is too short, is not
/// as long as its signed manifest says, or fails to be read is left out. One that
/// the player is not allowed to read is given as unreadable, one that the key did
/// not sign as untrusted, and one whose manifest cannot be used here as newer or
/// unfit. One that could not be checked, as the key or `openssl` failed, is given
/// as unchecked.
///
/// The files are taken in the order of `roots`, then of their paths: the first
/// `MAX_WAITING` that are offered, of at most `MAX_CHECKED` that are checked.
/// Only the first `MAX_ENTRIES` entries of a folder, as the file system lists
/// them, are looked at.
pub fn waiting(roots: &[&Path], key: &Path) -> Vec<Waiting> {
    waiting_with(roots, |path| Bundle::header(path, key))
}

/// One file as `seen` gives it. It differs once the file is another one or was written to.
#[derive(Debug, Clone, PartialEq, Eq)]
pub struct Seen {
    path: PathBuf,
    /// The device, the number, the length, and when it was written and changed.
    facts: [i128; 5],
}

/// The files that `waiting` would check, without opening them: as long as this
/// stays the same, so does what `waiting` says.
pub fn seen(roots: &[&Path]) -> Vec<Seen> {
    let files = roots.iter().flat_map(|root| runs(root)).take(MAX_CHECKED);
    files
        .filter_map(|path| {
            let about = fs::symlink_metadata(&path).ok()?;
            let time = |s: i64, ns: i64| i128::from(s) * 1_000_000_000 + i128::from(ns);
            let facts = [
                about.dev().into(),
                about.ino().into(),
                about.len().into(),
                time(about.mtime(), about.mtime_nsec()),
                time(about.ctime(), about.ctime_nsec()),
            ];
            Some(Seen { path, facts })
        })
        .collect()
}

/// `waiting` with another reading of a file's header, for tests.
pub fn waiting_with(
    roots: &[&Path],
    header: impl Fn(&Path) -> Result<Manifest, BundleError>,
) -> Vec<Waiting> {
    let mut found: Vec<Waiting> = roots
        .iter()
        .flat_map(|root| runs(root))
        .take(MAX_CHECKED)
        .filter_map(|path| check(path, &header))
        .take(MAX_WAITING)
        .collect();
    found.sort_by_cached_key(|w| {
        (
            w.name().to_lowercase(),
            w.version().to_string(),
            w.path.clone(),
        )
    });
    found
}

/// The files that may be `.run` files in one storage, sorted by path.
fn runs(root: &Path) -> Vec<PathBuf> {
    let mut folders: Vec<PathBuf> = fs::read_dir(root)
        .into_iter()
        .flatten()
        .take(MAX_ENTRIES)
        .filter_map(Result::ok)
        .filter(|entry| entry.file_name().eq_ignore_ascii_case("Apps") && is_dir(entry))
        .map(|entry| entry.path())
        .collect();
    folders.sort();
    let mut files: Vec<PathBuf> = folders
        .iter()
        .flat_map(|folder| fs::read_dir(folder).into_iter().flatten())
        .take(MAX_ENTRIES)
        .filter_map(Result::ok)
        .filter(|entry| is_run_name(&entry.file_name()) && is_file(entry))
        .map(|entry| entry.path())
        .collect();
    files.sort();
    files
}

/// Whether the entry is a folder itself, not a link to one.
fn is_dir(entry: &DirEntry) -> bool {
    entry.file_type().is_ok_and(|kind| kind.is_dir())
}

fn is_file(entry: &DirEntry) -> bool {
    entry.file_type().is_ok_and(|kind| kind.is_file())
}

/// `*.run` in any case, and not hidden.
fn is_run_name(name: &OsStr) -> bool {
    let bytes = name.as_bytes();
    bytes.first() != Some(&b'.')
        && bytes
            .len()
            .checked_sub(4)
            .is_some_and(|at| bytes[at..].eq_ignore_ascii_case(b".run"))
}

/// What to say of the file at `path`, or `None` to say nothing of it.
fn check(
    path: PathBuf,
    header: impl Fn(&Path) -> Result<Manifest, BundleError>,
) -> Option<Waiting> {
    let (size, trust) = match header(&path) {
        Ok(manifest) => (
            HEADER_LEN as u64 + manifest.payload_size,
            Trust::Trusted(manifest),
        ),
        Err(error) => {
            let trust = match error {
                BundleError::Io(why) if why.kind() == ErrorKind::PermissionDenied => {
                    Trust::Unreadable
                }
                // Unfinished, damaged or gone.
                BundleError::Io(_)
                | BundleError::NotRegular
                | BundleError::TooShort
                | BundleError::WrongSize { .. } => return None,
                BundleError::BadSignature => Trust::Untrusted,
                BundleError::Manifest(why) if why.is_newer() => Trust::Newer,
                BundleError::Manifest(_) => Trust::Unfit,
                _ => Trust::Unchecked,
            };
            (fs::symlink_metadata(&path).ok()?.len(), trust)
        }
    };
    Some(Waiting { path, size, trust })
}
