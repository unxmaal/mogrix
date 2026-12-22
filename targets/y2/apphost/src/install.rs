//! Installing and removing apps.
//!
//! Below the root are `.lock`, `<id>/`, `state/<id>/` and, while an install
//! runs, `.tmp-<id>`. An app's folder holds its releases, the `current` link,
//! and `.prev_<release>`: a link to the release that was current before it. No
//! release can have such a name, since a version has no `_`.

use crate::bundle::Bundle;
use crate::fsys::{self, Lock};
use crate::spawn::User;
use crate::unpack::{measure, unpack, Limits, UnpackError};
use std::ffi::OsString;
use std::fmt;
use std::fs::{self, DirBuilder, File, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::unix::fs::{symlink, DirBuilderExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The space that must stay free after an install.
pub const RESERVE: u64 = 96 << 20;

const LOCK: &str = ".lock";
const STATES: &str = "state";
const CURRENT: &str = "current";
const MANIFEST: &str = "app.json";
const TMP: &str = ".tmp-";
const PREVIOUS: &str = ".prev_";
const NEW_LINK: &str = ".new_link";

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
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        const MIB: u64 = 1 << 20;
        match self {
            InstallError::Busy => f.write_str("another install or removal is running"),
            InstallError::NoSpace { needed, free } => write!(
                f,
                "not enough space: {} MiB needed, {} MiB free",
                needed.div_ceil(MIB),
                free / MIB
            ),
            InstallError::FreeSpace(e) => write!(f, "cannot read the free space: {e}"),
            InstallError::Unpack(e) => e.fmt(f),
            InstallError::PayloadHasManifest => f.write_str("the app's files include app.json"),
            // Quoted, so that no name can break the line.
            InstallError::NotAFolder(path) => write!(f, "not a folder: {path:?}"),
            InstallError::State(e) => write!(f, "cannot set up the app's state folder: {e}"),
            InstallError::BadId => f.write_str("that is not an app id"),
            InstallError::NotInstalled => f.write_str("the app is not installed"),
            InstallError::Io(e) => write!(f, "file error: {e}"),
            InstallError::Stopped(step) => write!(f, "stopped after {step:?}"),
        }
    }
}

impl std::error::Error for InstallError {}

impl From<io::Error> for InstallError {
    fn from(e: io::Error) -> InstallError {
        InstallError::Io(e)
    }
}

impl From<UnpackError> for InstallError {
    fn from(e: UnpackError) -> InstallError {
        InstallError::Unpack(e)
    }
}

/// Installs a checked bundle, or updates the app it names. The release that was
/// current is kept; older ones are removed once the new one is current.
///
/// Fails at once with `Busy` while another install or removal runs.
pub fn install(
    bundle: &Bundle,
    target: &Target,
    hook: &mut Hook,
) -> Result<Installed, InstallError> {
    let root = target.root;
    make_root(root)?;
    let _lock = lock(root)?;
    passed(hook, Step::Locked)?;
    let tmp = root.join(format!("{TMP}{}", bundle.manifest().id));
    remove_leftovers(root)?;
    // Another app's leftovers may stay, but not this one's.
    delete(&tmp)?;
    passed(hook, Step::LeftoversRemoved)?;

    let installed = install_locked(bundle, target, &tmp, hook);
    match installed {
        // As after a crash, what is there stays.
        Err(InstallError::Stopped(_)) | Ok(_) => {}
        // The first error is the one to report.
        Err(_) => drop(delete(&tmp)),
    }
    installed
}

fn install_locked(
    bundle: &Bundle,
    target: &Target,
    tmp: &Path,
    hook: &mut Hook,
) -> Result<Installed, InstallError> {
    let root = target.root;
    let manifest = bundle.manifest();
    let limits = Limits::default();

    let needed = measure(bundle, &limits)?.saturating_add(RESERVE);
    let free = (target.free_space)(root).map_err(InstallError::FreeSpace)?;
    if free < needed {
        return Err(InstallError::NoSpace { needed, free });
    }
    passed(hook, Step::Measured)?;

    unpack(bundle, tmp, &limits)?;
    passed(hook, Step::Unpacked)?;
    write_manifest(bundle, tmp)?;
    passed(hook, Step::ManifestWritten)?;
    sync_tree(tmp)?;
    passed(hook, Step::Synced)?;

    make_state(root, &manifest.id, target.user)?;
    passed(hook, Step::StateReady)?;

    let app = root.join(&manifest.id);
    make_folder(&app)?;
    sync(root)?;
    let release = format!("{}-{}", manifest.version, manifest.build);
    let record = app.join(format!("{PREVIOUS}{release}"));
    // The same release again leaves the record of its previous one.
    match current(&app)? {
        Some(old) if old != release.as_str() => {
            replace_link(&app, &record, Path::new(&old), hook, None)?;
        }
        Some(_) => {}
        None => drop(delete(&record)?),
    }
    passed(hook, Step::PreviousRecorded)?;

    let folder = app.join(&release);
    if exists(&folder)? {
        // It may be damaged, and `current` may lead to it. The exchange puts a
        // whole one in its place without a moment with neither.
        fsys::exchange(tmp, &folder)?;
    } else {
        fs::rename(tmp, &folder)?;
    }
    passed(hook, Step::ReleaseInPlace)?;
    sync(&app)?;
    sync(root)?;
    passed(hook, Step::ReleaseSynced)?;

    let link = app.join(CURRENT);
    replace_link(&app, &link, Path::new(&release), hook, Some(Step::LinkMade))?;
    passed(hook, Step::Switched)?;
    sync(&app)?;
    passed(hook, Step::SwitchSynced)?;

    // The new release runs from here on, so a failure is only reported.
    let cleanup_failed = clean(&app, &release, tmp, hook)?;
    Ok(Installed {
        id: manifest.id.clone(),
        release,
        cleanup_failed,
    })
}

/// Removes all but the current release, its previous one and the links to them,
/// and what an exchange left in `tmp`. Gives the first failure.
fn clean(
    app: &Path,
    release: &str,
    tmp: &Path,
    hook: &mut Hook,
) -> Result<Option<io::Error>, InstallError> {
    let record = OsString::from(format!("{PREVIOUS}{release}"));
    let mut kept = vec![OsString::from(CURRENT), release.into()];
    let mut failed = None;
    let mut unwanted = vec![tmp.to_path_buf()];
    let found = fs::read_link(app.join(&record))
        .map(Some)
        .or_else(absent)
        .and_then(|previous| {
            kept.extend(previous.map(PathBuf::into_os_string));
            kept.push(record);
            for entry in fs::read_dir(app)? {
                let entry = entry?;
                if !kept.contains(&entry.file_name()) {
                    unwanted.push(entry.path());
                }
            }
            Ok(())
        });
    if let Err(e) = found {
        failed = Some(e);
    }
    for path in unwanted {
        match delete(&path) {
            Ok(true) => passed(hook, Step::Removed)?,
            Ok(false) => {}
            Err(e) => failed = failed.or(Some(e)),
        }
    }
    Ok(failed)
}

/// Removes the app `id` below `root`, and its state folder if `with_state`.
///
/// The app stops being listed first. After a removal that was stopped, this
/// finishes it. Fails at once with `Busy` while another install or removal runs.
pub fn remove(
    root: &Path,
    id: &str,
    with_state: bool,
    hook: &mut Hook,
) -> Result<(), InstallError> {
    if !valid_id(id) {
        return Err(InstallError::BadId);
    }
    if !exists(root)? {
        return Err(InstallError::NotInstalled);
    }
    let _lock = lock(root)?;
    passed(hook, Step::Locked)?;

    let app = root.join(id);
    let states = root.join(STATES);
    let state = states.join(id);
    let installed = exists(&app)?;
    if installed {
        must_be_folder(&app)?;
    }
    let has_state = with_state && exists(&states)? && {
        must_be_folder(&states)?;
        exists(&state)?
    };
    if !installed && !has_state && !exists(&root.join(format!("{TMP}{id}")))? {
        return Err(InstallError::NotInstalled);
    }

    if installed {
        delete(&app.join(CURRENT))?;
        sync(&app)?;
        passed(hook, Step::Unlisted)?;
        delete(&app)?;
        sync(root)?;
        passed(hook, Step::AppRemoved)?;
    }
    remove_leftovers(root)?;
    delete(&root.join(format!("{TMP}{id}")))?;
    passed(hook, Step::LeftoversRemoved)?;
    if has_state {
        // The app wrote what is in here. No link in it is followed.
        delete(&state)?;
        sync(&states)?;
        passed(hook, Step::StateRemoved)?;
    }
    Ok(())
}

/// The id rule of `manifest.rs`: `[a-z0-9][a-z0-9-]{0,31}`, and not a name
/// that is taken.
fn valid_id(id: &str) -> bool {
    let plain = |b: u8| b.is_ascii_lowercase() || b.is_ascii_digit();
    id.len() <= 32
        && id.bytes().next().is_some_and(plain)
        && id.bytes().all(|b| plain(b) || b == b'-')
        && id != STATES
        && id != "y2player"
}

fn passed(hook: &mut Hook, step: Step) -> Result<(), InstallError> {
    hook(step).map_err(|_| InstallError::Stopped(step))
}

fn lock(root: &Path) -> Result<Lock, InstallError> {
    Lock::take(&root.join(LOCK))?.ok_or(InstallError::Busy)
}

/// `None` for something that is not there.
fn absent<T>(e: io::Error) -> io::Result<Option<T>> {
    if e.kind() == io::ErrorKind::NotFound {
        Ok(None)
    } else {
        Err(e)
    }
}

/// Whether there is anything at `path`, a link that leads nowhere included.
fn exists(path: &Path) -> io::Result<bool> {
    Ok(fs::symlink_metadata(path)
        .map(Some)
        .or_else(absent)?
        .is_some())
}

/// Removes what is at `path`, without following links. Says whether there was
/// anything.
fn delete(path: &Path) -> io::Result<bool> {
    let Some(found) = fs::symlink_metadata(path).map(Some).or_else(absent)? else {
        return Ok(false);
    };
    if found.is_dir() {
        fs::remove_dir_all(path)?;
    } else {
        fs::remove_file(path)?;
    }
    Ok(true)
}

/// Removes what stopped installs left. Under the lock, all of it is left over.
fn remove_leftovers(root: &Path) -> io::Result<()> {
    for entry in fs::read_dir(root)? {
        let entry = entry?;
        if entry
            .file_name()
            .as_encoded_bytes()
            .starts_with(TMP.as_bytes())
        {
            // What cannot go does not stop work on another app.
            let _ = delete(&entry.path());
        }
    }
    Ok(())
}

/// Syncs a file or a folder.
fn sync(path: &Path) -> io::Result<()> {
    File::open(path)?.sync_all()
}

/// Syncs everything in a freshly unpacked folder, which holds no links.
fn sync_tree(folder: &Path) -> io::Result<()> {
    let mut folders = vec![folder.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(&folder)? {
            let entry = entry?;
            if entry.file_type()?.is_dir() {
                folders.push(entry.path());
            } else {
                sync(&entry.path())?;
            }
        }
        sync(&folder)?;
    }
    Ok(())
}

fn must_be_folder(path: &Path) -> Result<(), InstallError> {
    if fs::symlink_metadata(path)?.is_dir() {
        Ok(())
    } else {
        Err(InstallError::NotAFolder(path.to_path_buf()))
    }
}

/// Makes a folder that all may enter, or takes the one that is there, and sets
/// its mode whatever the umask was.
fn make_folder(path: &Path) -> Result<(), InstallError> {
    match DirBuilder::new().create(path) {
        Ok(()) => {}
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => must_be_folder(path)?,
        Err(e) => return Err(e.into()),
    }
    fs::set_permissions(path, Permissions::from_mode(0o755))?;
    Ok(())
}

/// Makes the root and the folders it is in, where they are not there yet. The
/// root itself may be a link.
fn make_root(root: &Path) -> Result<(), InstallError> {
    let mut missing = Vec::new();
    for folder in root.ancestors() {
        if folder.as_os_str().is_empty() || folder.exists() {
            break;
        }
        missing.push(folder);
    }
    for folder in missing.into_iter().rev() {
        make_folder(folder)?;
        if let Some(parent) = folder.parent().filter(|p| !p.as_os_str().is_empty()) {
            sync(parent)?;
        }
    }
    fs::set_permissions(root, Permissions::from_mode(0o755))?;
    Ok(())
}

/// Makes `state/<id>`, or takes the one that is there with all in it, and gives
/// it to `user`.
fn make_state(root: &Path, id: &str, user: User) -> Result<(), InstallError> {
    let states = root.join(STATES);
    make_folder(&states)?;
    let state = states.join(id);
    let made = match DirBuilder::new().mode(0o700).create(&state) {
        Ok(()) => true,
        Err(e) if e.kind() == io::ErrorKind::AlreadyExists => {
            must_be_folder(&state)?;
            false
        }
        Err(e) => return Err(InstallError::State(e)),
    };
    if let Err(e) = fsys::own_folder(&state, user, 0o700) {
        if made {
            // The first error is the one to report.
            let _ = fs::remove_dir(&state);
        }
        return Err(InstallError::State(e));
    }
    sync(&states)?;
    sync(root)?;
    Ok(())
}

/// Writes the signed manifest, without its padding, to `app.json`.
fn write_manifest(bundle: &Bundle, release: &Path) -> Result<(), InstallError> {
    let mut bytes = bundle.manifest_bytes();
    while let Some(rest) = bytes.strip_suffix(b"\n") {
        bytes = rest;
    }
    let mut file = OpenOptions::new()
        .write(true)
        .create_new(true)
        .open(release.join(MANIFEST))
        .map_err(|e| {
            if e.kind() == io::ErrorKind::AlreadyExists {
                InstallError::PayloadHasManifest
            } else {
                InstallError::Io(e)
            }
        })?;
    file.write_all(bytes)?;
    file.set_permissions(Permissions::from_mode(0o644))?;
    Ok(())
}

/// The release that `current` names, if there is one.
fn current(app: &Path) -> io::Result<Option<OsString>> {
    Ok(fs::read_link(app.join(CURRENT))
        .map(Some)
        .or_else(absent)?
        .map(PathBuf::into_os_string))
}

/// Puts a link to `to` at `link`, in place of what is there, in one step.
fn replace_link(
    app: &Path,
    link: &Path,
    to: &Path,
    hook: &mut Hook,
    made: Option<Step>,
) -> Result<(), InstallError> {
    let new = app.join(NEW_LINK);
    delete(&new)?;
    symlink(to, &new)?;
    sync(app)?;
    if let Some(step) = made {
        passed(hook, step)?;
    }
    fs::rename(&new, link)?;
    sync(app)?;
    Ok(())
}
