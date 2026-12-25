//! Hands an app the one file it names, such as an API key, from the storage.

use crate::spawn::User;
use std::io;
use std::path::{Path, PathBuf};

/// Copies the file `name` from the first folder of `storage` that has it into
/// `home`. True if it wrote one.
pub fn hand_over(
    _storage: &[PathBuf],
    _name: &str,
    _home: &Path,
    _user: Option<User>,
) -> io::Result<bool> {
    // Wrong on purpose until the tests are in: claims to have written.
    Ok(true)
}
