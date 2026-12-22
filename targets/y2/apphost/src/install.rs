//! Installing and removing apps.

use crate::bundle::Bundle;
use crate::spawn::User;
use crate::unpack::UnpackError;
use std::fmt;
use std::io;
use std::path::{Path, PathBuf};

/// The space that must stay free after an install.
pub const RESERVE: u64 = 96 << 20;

/// A point that an install or a removal has passed.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub enum Step {
    Locked,
    LeftoversRemoved,
    Measured,
    Unpacked,
    ManifestWritten,
    Synced,
    StateReady,
    PreviousRecorded,
    ReleaseInPlace,
    ReleaseSynced,
    LinkMade,
    Switched,
    SwitchSynced,
    Removed,
    Unlisted,
    AppRemoved,
    StateRemoved,
}

/// Called after each step. An error stops the work there, as a crash would.
pub type Hook<'a> = dyn FnMut(Step) -> io::Result<()> + 'a;

/// Where and for whom to install.
pub struct Target<'a> {
    /// `/data/apps` on the player.
    pub root: &'a Path,
    /// Who owns the state folders.
    pub user: User,
    /// How many bytes are free where `root` is.
    pub free_space: &'a dyn Fn(&Path) -> io::Result<u64>,
}

/// What was installed.
#[derive(Debug)]
pub struct Installed {
    pub id: String,
    /// The folder of this release: `<version>-<build>`.
    pub release: String,
    /// Why old files are still there. The next install tries again.
    pub cleanup_failed: Option<io::Error>,
}

/// Why an app was not installed or removed.
#[derive(Debug)]
pub enum InstallError {
    /// Another install or removal holds the lock.
    Busy,
    /// Too little space: `needed` includes the reserve.
    NoSpace { needed: u64, free: u64 },
    /// The free space could not be read.
    FreeSpace(io::Error),
    /// The payload was refused or could not be unpacked.
    Unpack(UnpackError),
    /// The payload has an `app.json`, which only the installer writes.
    PayloadHasManifest,
    /// Something that must be a folder is a link or a file.
    NotAFolder(PathBuf),
    /// The state folder could not be made or given to the app's user.
    State(io::Error),
    /// Not an id that an app may have.
    BadId,
    /// There is nothing to remove.
    NotInstalled,
    /// A file or folder could not be read, made or removed.
    Io(io::Error),
    /// The hook stopped the work.
    Stopped(Step),
}

impl fmt::Display for InstallError {
    fn fmt(&self, _f: &mut fmt::Formatter<'_>) -> fmt::Result {
        todo!()
    }
}

/// Installs a checked bundle, or updates the app it names.
///
/// Fails at once with `Busy` while another install or removal runs.
pub fn install(
    _bundle: &Bundle,
    _target: &Target,
    _hook: &mut Hook,
) -> Result<Installed, InstallError> {
    todo!()
}

/// Removes the app `id` below `root`, and its state folder if `with_state`.
pub fn remove(
    _root: &Path,
    _id: &str,
    _with_state: bool,
    _hook: &mut Hook,
) -> Result<(), InstallError> {
    todo!()
}
