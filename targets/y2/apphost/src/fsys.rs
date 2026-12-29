//! What the installer needs of the file system that `std` does not give.

use crate::spawn::User;
use std::ffi::CString;
use std::fs::{self, File, OpenOptions, Permissions};
use std::io;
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
        if unsafe { libc::flock(file.as_raw_fd(), libc::LOCK_EX | libc::LOCK_NB) } == 0 {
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

/// Gives the folder at `path`, never what a link there leads to, to `user`. If it was another
/// user's, as after going back from a later image, so is all that this one had in it.
pub(crate) fn own_folder(path: &Path, user: User, mode: u32) -> io::Result<()> {
    let folder = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_DIRECTORY)
        .open(path)?;
    let before = folder.metadata()?.uid();
    if before != user.uid && before != 0 {
        // The folder itself comes last: cut short, the next start does it again.
        own_content(path, before, user)?;
    }
    fchown(&folder, Some(user.uid), Some(user.gid))?;
    folder.set_permissions(Permissions::from_mode(mode))?;
    folder.sync_all()
}

/// Gives what `before` has below `folder` to `user`. What is someone else's stays so: a hard
/// link could make it seem the app's.
fn own_content(folder: &Path, before: u32, user: User) -> io::Result<()> {
    let mut folders = vec![folder.to_owned()];
    while let Some(folder) = folders.pop() {
        for entry in fs::read_dir(folder)? {
            let entry = entry?;
            // Neither this nor `lchown` follows a link.
            let found = entry.metadata()?;
            if found.is_dir() {
                folders.push(entry.path());
            }
            if found.uid() == before {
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

/// The user that apps run as, and that owns their state folders: user 990 when
/// this process is root, as on the player, else this process's own user. The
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
