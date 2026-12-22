//! Unpacking the payload of a checked `.run` file.

use crate::bundle::Bundle;
use std::io;
use std::path::Path;

/// How much an archive may unpack to.
#[derive(Debug, Clone, Copy, PartialEq, Eq)]
pub struct Limits {
    /// Files and folders together.
    pub entries: u64,
    /// Bytes of all files together.
    pub bytes: u64,
}

impl Default for Limits {
    fn default() -> Limits {
        Limits {
            entries: 10_000,
            bytes: 256 << 20,
        }
    }
}

/// Why a payload was not unpacked.
#[derive(Debug)]
pub enum UnpackError {
    /// The target is already there. It is left alone.
    Exists,
    /// A file or folder could not be made or written.
    Io(io::Error),
    /// `openssl` could not be run, or did not do its job.
    Openssl(io::Error),
    /// The payload could not be read as a `tar.gz`.
    Archive(io::Error),
    /// The archive stops before its end.
    Truncated,
    /// A name that is not a relative path of plain UTF-8 names.
    BadName,
    /// An entry that is neither a regular file nor a folder: its type byte.
    BadType(u8),
    /// A long-name or PAX record that is too long or says what is not allowed.
    BadRecord,
    /// Two entries with one name.
    Duplicate,
    /// An entry inside something that is a file.
    NotAFolder,
    /// More files and folders than the limit.
    TooManyEntries,
    /// More bytes than the limit.
    TooMuchData,
    /// The manifest's `exec` is not a file in the archive.
    MissingExec,
    /// The manifest's `exec` has no execute bit.
    NotExecutable,
    /// The bytes unpacked do not have the manifest's SHA-256.
    WrongHash,
}

/// Unpacks the payload of `bundle` into `target`, which must not exist. On any
/// error `target` is removed again.
pub fn unpack(bundle: &Bundle, target: &Path, limits: &Limits) -> Result<(), UnpackError> {
    let _ = (bundle, target, limits);
    todo!()
}
