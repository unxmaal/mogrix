//! What the installer needs of the file system that `std` does not give.

use crate::spawn::User;
use crate::users::AppUsers;
use std::ffi::CString;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io::{self, Read};
use std::os::fd::AsRawFd;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{fchown, lchown, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::Path;

fn c_path(path: &Path) -> io::Result<CString> {
    CString::new(path.as_os_str().as_bytes()).map_err(|_| io::ErrorKind::InvalidInput.into())
}

/// The bytes that may still be written, by a process that is not root, to the
/// file system that holds `path`.
// The fields are narrower on the player than on the build machine.
#[allow(clippy::unnecessary_cast)]
pub fn free_space(path: &Path) -> io::Result<u64> {
    let path = c_path(path)?;
    // SAFETY: statvfs64 is plain data, for which zero is a value.
    let mut found: libc::statvfs64 = unsafe { std::mem::zeroed() };
    // SAFETY: the path ends in NUL and `found` is valid for writing.
    if unsafe { libc::statvfs64(path.as_ptr(), &mut found) } != 0 {
        return Err(io::Error::last_os_error());
    }
    Ok((found.f_bavail as u64).saturating_mul(found.f_frsize as u64))
}

/// An exclusive lock on a file, held until dropped. The kernel also releases it
/// when the process that holds it ends.
#[derive(Debug)]
pub struct Lock(File);

impl Lock {
    /// Takes the lock on `path`, or returns `None` at once if it is taken. The
    /// file is made if need be, for its owner alone, so that no app can hold
    /// the lock.
    pub fn take(path: &Path) -> io::Result<Option<Lock>> {
        Lock::with(path, libc::LOCK_NB)
    }

    /// The same, but waits for its turn. Only for a lock that is never held for long.
    pub(crate) fn wait(path: &Path) -> io::Result<Lock> {
        loop {
            match Lock::with(path, 0) {
                Ok(Some(lock)) => return Ok(lock),
                Ok(None) => {}
                Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
                Err(error) => return Err(error),
            }
        }
    }

    fn with(path: &Path, how: libc::c_int) -> io::Result<Option<Lock>> {
        // `std` opens every file close-on-exec.
        let file = OpenOptions::new()
            .write(true)
            .create(true)
            .truncate(false)
            .mode(0o600)
            .custom_flags(libc::O_NOFOLLOW)
            .open(path)?;
        file.set_permissions(Permissions::from_mode(0o600))?;
        // SAFETY: flock only takes a descriptor, which `file` keeps open.
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | how) } == 0 {
            return Ok(Some(Lock(file)));
        }
        let error = io::Error::last_os_error();
        if error.kind() == io::ErrorKind::WouldBlock {
            Ok(None)
        } else {
            Err(error)
        }
    }
}

impl Drop for Lock {
    fn drop(&mut self) {
        // Closing is not enough while a child forked by another thread has yet
        // to exec and so still shares the file.
        // SAFETY: as above.
        unsafe { libc::flock(self.0.as_raw_fd(), libc::LOCK_UN) };
    }
}

/// Sets what is not so already: storage that is read-only refuses even to set the same again.
pub(crate) fn set_mode(path: &Path, mode: u32) -> io::Result<()> {
    if fs::metadata(path)?.mode() & 0o7777 == mode {
        return Ok(());
    }
    fs::set_permissions(path, Permissions::from_mode(mode))
}

/// Called over and over while files are given to another user. An error ends that, and what is
/// left is done the next time.
pub(crate) type GoesOn<'a> = &'a mut dyn FnMut() -> io::Result<()>;

/// Gives the folder at `path`, never what a link there leads to, to `user`. If it was another
/// user's, as after an update or going back, so is all in it that this one had, or a user that is
/// `app`s'.
pub(crate) fn own_folder(
    path: &Path,
    user: User,
    mode: u32,
    app: &dyn Fn(u32) -> bool,
    goes_on: GoesOn<'_>,
) -> io::Result<()> {
    let folder = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(path)?;
    let found = folder.metadata()?;
    let before = found.uid();
    // Also where nothing can be changed. The owner and the mode come last, so all is done.
    if (before, found.gid(), found.mode() & 0o7777) == (user.uid, user.gid, mode) {
        return Ok(());
    }
    if before != user.uid && before != 0 {
        // The folder itself comes last: cut short, the next start does it again.
        own_content(path, before, user, app, goes_on)?;
    }
    fchown(&folder, Some(user.uid), Some(user.gid))?;
    folder.set_permissions(Permissions::from_mode(mode))?;
    folder.sync_all()
}

/// How much of a copy is written before `GoesOn` is called again.
const COPY_PART: u64 = 8 << 20;
/// What a copy is called until it takes the file's place.
const COPY: &str = ".mogrix-copy";

/// Removes the copy that one cut short has left at `path`, if any.
fn remove_copy(path: &Path) -> io::Result<()> {
    match fs::remove_file(path) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => Err(error),
        _ => Ok(()),
    }
}

/// Puts a copy that is `user`'s in place of the file at `path`, whose other names keep it.
fn own_copy(path: &Path, user: User, goes_on: GoesOn<'_>) -> io::Result<()> {
    let mut from = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW)
        .open(path)?;
    let mode = from.metadata()?.permissions().mode() & 0o777;
    let beside = path.with_file_name(COPY);
    remove_copy(&beside)?;
    let mut to = OpenOptions::new()
        .write(true)
        .create_new(true)
        .mode(0o600)
        .open(&beside)?;
    while io::copy(&mut (&mut from).take(COPY_PART), &mut to)? == COPY_PART {
        // Else the last one would take as long as all.
        to.sync_data()?;
        goes_on()?;
    }
    fchown(&to, Some(user.uid), Some(user.gid))?;
    to.set_permissions(Permissions::from_mode(mode))?;
    to.sync_all()?;
    fs::rename(&beside, path)
}

/// Gives what `before` or a user that is `app`s' has below `folder` to `user`. What is someone
/// else's stays so: a hard link could make it seem the app's.
fn own_content(
    folder: &Path,
    before: u32,
    user: User,
    app: &dyn Fn(u32) -> bool,
    goes_on: GoesOn<'_>,
) -> io::Result<()> {
    let mut folders = vec![folder.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder)? {
            goes_on()?;
            let entry = entry?;
            // The folder may still list a copy that has taken its file's place since.
            if entry.file_name() == COPY {
                remove_copy(&entry.path())?;
                continue;
            }
            // Neither this nor `lchown` follows a link.
            let found = entry.metadata()?;
            if found.is_dir() {
                folders.push(entry.path());
            }
            // A file with a second name may be another app's too, from when all shared one user.
            let shared = !found.is_dir() && found.nlink() > 1;
            if shared && found.is_file() && found.uid() == before {
                own_copy(&entry.path(), user, goes_on)?;
            } else if !shared && (found.uid() == before || app(found.uid())) {
                lchown(entry.path(), Some(user.uid), Some(user.gid))?;
            }
        }
    }
    Ok(())
}

/// Swaps what two paths name, in one step.
pub(crate) fn exchange(one: &Path, other: &Path) -> io::Result<()> {
    let (one, other) = (c_path(one)?, c_path(other)?);
    // By number, as not every libc has a function for it.
    // SAFETY: both paths end in NUL.
    let done = unsafe {
        libc::syscall(
            libc::SYS_renameat2,
            libc::AT_FDCWD,
            one.as_ptr(),
            libc::AT_FDCWD,
            other.as_ptr(),
            libc::RENAME_EXCHANGE,
        )
    };
    if done == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Whether this process has root's rights.
pub fn is_root() -> bool {
    // SAFETY: geteuid only reads the process's own id.
    unsafe { libc::geteuid() == 0 }
}

/// The users that apps run as, and that own their state folders: those of the player when this
/// process is root, else this process's own user.
pub fn app_users() -> AppUsers {
    if is_root() {
        AppUsers::DEVICE
    } else {
        AppUsers::only(app_user())
    }
}

/// The user of an app that this process starts without the launcher: user 990 when
/// this process is root, else this process's own user. The
/// ids are read from the process, never from the environment.
pub fn app_user() -> User {
    // SAFETY: geteuid and getegid only read the process's own ids.
    let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
    if uid == 0 {
        User { uid: 990, gid: 990 }
    } else {
        User { uid, gid }
    }
}
