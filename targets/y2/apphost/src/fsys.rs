//! What the installer needs of the file system that `std` does not give.

use crate::spawn::User;
use std::io;
use std::path::Path;

/// The bytes that may still be written to the file system that holds `path`.
pub fn free_space(_path: &Path) -> io::Result<u64> {
    todo!()
}

/// An exclusive lock on a file, held until dropped.
#[derive(Debug)]
pub struct Lock;

impl Lock {
    /// Takes the lock on `path`, or returns `None` at once if it is taken.
    pub fn take(_path: &Path) -> io::Result<Option<Lock>> {
        todo!()
    }
}

/// Gives the folder at `path`, never what a link there leads to, to `user`.
pub(crate) fn _own_folder(_path: &Path, _user: User, _mode: u32) -> io::Result<()> {
    todo!()
}
