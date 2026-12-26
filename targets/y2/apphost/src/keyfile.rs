//! Hands an app the one file it names, such as an API key, from the storage.
//!
//! What is copied onto the player over USB is for root alone, so the app, which
//! is another user, cannot read it where it is. No error holds any of the
//! contents.

use crate::spawn::User;
use std::ffi::CStr;
use std::fs::{File, FileTimes, Metadata, OpenOptions, Permissions};
use std::io::{self, Write};
use std::os::fd::{AsRawFd, FromRawFd};
use std::os::unix::fs::{fchown, FileExt, MetadataExt, OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::time::SystemTime;

/// The most a key file may hold.
const MAX_BYTES: usize = 8 * 1024;
const MODE: u32 = 0o600;
/// What the key is written as before it has its name.
const TEMPORARY: &CStr = c".key-new";

/// A key as it was found in the storage. It has no `Debug`, which would show it.
pub struct Key {
    contents: Vec<u8>,
    modified: SystemTime,
    time: (i64, i64),
}

/// Copies the file `name` from the first folder of `storage` that has it into
/// `home`, for `user` alone to read and with the time it had. `None` leaves the
/// owner as it is. True if it wrote one.
///
/// `home` is the app's own, so no link in it, or in its place, is followed.
pub fn hand_over(
    storage: &[PathBuf],
    name: &str,
    home: &Path,
    user: Option<User>,
) -> io::Result<bool> {
    match find(storage, name)? {
        Some(source) => put(&source, name, home, user),
        None => Ok(false),
    }
}

/// Reads the key from a file that somebody else opened, from its start. No more
/// is read than the file's size, which is 0 for those the system makes up, some
/// of which would never end.
pub fn read(file: &File) -> io::Result<Key> {
    read_up_to(file, file.metadata()?.len())
}

/// Writes the key as the file `name` in `home`, as `hand_over` does.
pub fn put(source: &Key, name: &str, home: &Path, user: Option<User>) -> io::Result<bool> {
    let name = std::ffi::CString::new(name)?;
    let home = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_DIRECTORY | libc::O_NOFOLLOW)
        .open(home)?;
    if is_there(&home, &name, source, user)? {
        return Ok(false);
    }

    match unlink_at(&home, TEMPORARY) {
        Err(error) if error.kind() != io::ErrorKind::NotFound => return Err(error),
        _ => {}
    }
    let file = open_at(
        &home,
        TEMPORARY,
        libc::O_WRONLY | libc::O_CREAT | libc::O_EXCL | libc::O_NOFOLLOW,
    )?;
    let written = write(file, source, user).and_then(|()| rename_at(&home, TEMPORARY, &name));
    if let Err(error) = written {
        // The first error says more than one from here would.
        let _ = unlink_at(&home, TEMPORARY);
        return Err(error);
    }
    home.sync_all()?;
    Ok(true)
}

/// The key in the first folder that has a regular file of that name.
fn find(storage: &[PathBuf], name: &str) -> io::Result<Option<Key>> {
    for folder in storage {
        // Not to wait for a writer if it is a pipe.
        let opened = OpenOptions::new()
            .read(true)
            .custom_flags(libc::O_NOFOLLOW | libc::O_NONBLOCK | libc::O_CLOEXEC)
            .open(folder.join(name));
        let file = match opened {
            Ok(file) => file,
            // Nothing there, a link, or a socket.
            Err(error)
                if matches!(
                    error.raw_os_error(),
                    Some(libc::ENOENT | libc::ENOTDIR | libc::ELOOP | libc::ENXIO)
                ) =>
            {
                continue
            }
            Err(error) => return Err(error),
        };
        let found = file.metadata()?;
        if !found.is_file() {
            continue;
        }
        return read_up_to(&file, u64::MAX).map(Some);
    }
    Ok(None)
}

/// Reads the first `most` bytes of `file`, wherever its reader is.
fn read_up_to(file: &File, most: u64) -> io::Result<Key> {
    // Before the reading, so that a later change gives another time.
    let found = file.metadata()?;
    // Counted as it is read, as the file can grow meanwhile.
    let mut contents = vec![0; most.min(MAX_BYTES as u64 + 1) as usize];
    let mut length = 0;
    while let Some(room) = contents.get_mut(length..).filter(|room| !room.is_empty()) {
        match file.read_at(room, length as u64) {
            Ok(0) => break,
            Ok(got) => length += got,
            Err(error) if error.kind() == io::ErrorKind::Interrupted => {}
            Err(error) => return Err(error),
        }
    }
    if length > MAX_BYTES {
        return Err(io::Error::new(
            io::ErrorKind::InvalidData,
            "the key file is too long",
        ));
    }
    contents.truncate(length);
    Ok(Key {
        contents,
        modified: found.modified()?,
        time: (found.mtime(), found.mtime_nsec()),
    })
}

/// Whether `home` already has this key, as far as size and time tell, with the
/// right owner and mode.
fn is_there(home: &File, name: &CStr, source: &Key, user: Option<User>) -> io::Result<bool> {
    // `O_PATH` opens a link itself, and asks nothing of a pipe.
    let found: Metadata = match open_at(home, name, libc::O_PATH | libc::O_NOFOLLOW) {
        Ok(file) => file.metadata()?,
        Err(error) if error.kind() == io::ErrorKind::NotFound => return Ok(false),
        Err(error) => return Err(error),
    };
    Ok(found.is_file()
        && found.len() == source.contents.len() as u64
        && (found.mtime(), found.mtime_nsec()) == source.time
        && found.mode() & 0o7777 == MODE
        && user.is_none_or(|user| (found.uid(), found.gid()) == (user.uid, user.gid)))
}

fn write(mut file: File, source: &Key, user: Option<User>) -> io::Result<()> {
    // The umask may have taken from the mode that was asked for.
    file.set_permissions(Permissions::from_mode(MODE))?;
    if let Some(user) = user {
        fchown(&file, Some(user.uid), Some(user.gid))?;
    }
    file.write_all(&source.contents)?;
    file.set_times(FileTimes::new().set_modified(source.modified))?;
    file.sync_all()
}

/// Opens `name` in `folder`. A file that this makes has mode 0600.
fn open_at(folder: &File, name: &CStr, flags: libc::c_int) -> io::Result<File> {
    // SAFETY: the name ends in NUL and `folder` keeps its descriptor open.
    let fd = unsafe {
        libc::openat(
            folder.as_raw_fd(),
            name.as_ptr(),
            flags | libc::O_CLOEXEC,
            MODE as libc::c_uint,
        )
    };
    if fd < 0 {
        return Err(io::Error::last_os_error());
    }
    // SAFETY: the descriptor is new and nothing else owns it.
    Ok(unsafe { File::from_raw_fd(fd) })
}

/// Removes a file or link, not a folder.
fn unlink_at(folder: &File, name: &CStr) -> io::Result<()> {
    // SAFETY: as in `open_at`.
    if unsafe { libc::unlinkat(folder.as_raw_fd(), name.as_ptr(), 0) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}

/// Renames within `folder`. A link at `to` is replaced, not followed.
fn rename_at(folder: &File, from: &CStr, to: &CStr) -> io::Result<()> {
    let fd = folder.as_raw_fd();
    // SAFETY: as in `open_at`.
    if unsafe { libc::renameat(fd, from.as_ptr(), fd, to.as_ptr()) } == 0 {
        Ok(())
    } else {
        Err(io::Error::last_os_error())
    }
}
