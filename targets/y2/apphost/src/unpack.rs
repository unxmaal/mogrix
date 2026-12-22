//! Unpacking the payload of a checked `.run` file.

use crate::bundle::{Bundle, Hasher};
use flate2::read::GzDecoder;
use std::collections::{HashMap, HashSet};
use std::fmt;
use std::fs::{self, DirBuilder, OpenOptions, Permissions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{OpenOptionsExt, PermissionsExt};
use std::path::{Path, PathBuf};

/// The longest long-name or PAX record read into memory.
const MAX_RECORD: u64 = 4096;
/// The most there may be after the end of the archive, once decompressed. `tar`
/// pads to 10 KiB.
const MAX_PADDING: u64 = 1 << 20;
/// The unit of disk space that `measure` counts in.
const BLOCK: u64 = 4096;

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

impl fmt::Display for UnpackError {
    fn fmt(&self, f: &mut fmt::Formatter<'_>) -> fmt::Result {
        use UnpackError::*;
        match self {
            Exists => f.write_str("the folder to unpack into is already there"),
            Io(e) => write!(f, "cannot write the app's files: {e}"),
            Openssl(e) => write!(f, "openssl failed: {e}"),
            // The crate's messages can quote the archive.
            Archive(e) => write!(
                f,
                "the app's files cannot be read: {}",
                e.to_string().escape_debug()
            ),
            Truncated => f.write_str("the app's files are cut short"),
            BadName => f.write_str("the archive has a file name that is not allowed"),
            BadType(kind) => write!(f, "the archive has an entry of type {kind}, not allowed"),
            BadRecord => f.write_str("the archive has a record that is not allowed"),
            Duplicate => f.write_str("the archive has one name twice"),
            NotAFolder => f.write_str("the archive has an entry inside a file"),
            TooManyEntries => f.write_str("the app has too many files"),
            TooMuchData => f.write_str("the app's files are too large"),
            MissingExec => f.write_str("the app's program is not in the archive"),
            NotExecutable => f.write_str("the app's program may not be run"),
            WrongHash => f.write_str("the app's files do not match its signature"),
        }
    }
}

impl std::error::Error for UnpackError {}

/// The disk space that unpacking `bundle` takes: each file rounded up to whole
/// blocks, and a block for each file and folder. Writes nothing.
///
/// The archive is held to the same rules as by `unpack`, except that neither its
/// hash nor the manifest's `exec` is looked at.
pub fn measure(bundle: &Bundle, limits: &Limits) -> Result<u64, UnpackError> {
    extract(bundle.payload(), None, limits)
}

/// Unpacks the payload of `bundle` into `target`, which must not exist. On any
/// error `target` is removed again.
///
/// Folders get mode 755, and files 755 if any execute bit is set, else 644.
/// The caller syncs.
pub fn unpack(bundle: &Bundle, target: &Path, limits: &Limits) -> Result<(), UnpackError> {
    DirBuilder::new().create(target).map_err(|e| {
        if e.kind() == io::ErrorKind::AlreadyExists {
            UnpackError::Exists
        } else {
            UnpackError::Io(e)
        }
    })?;
    let unpacked = fill(bundle, target, limits);
    if unpacked.is_err() {
        // The first error is the one to report.
        let _ = fs::remove_dir_all(target);
    }
    unpacked
}

/// `unpack` into the folder it has made.
fn fill(bundle: &Bundle, target: &Path, limits: &Limits) -> Result<(), UnpackError> {
    set_mode(target, 0o755)?;
    let mut payload = Tee {
        data: bundle.payload(),
        hasher: bundle.hasher().map_err(UnpackError::Openssl)?,
        failed: None,
    };
    let unpacked = extract(&mut payload, Some(target), limits).and_then(|_| {
        // Hash what the unpacker did not ask for.
        io::copy(&mut payload, &mut io::sink()).map_err(UnpackError::Archive)
    });
    if let Some(e) = payload.failed {
        return Err(UnpackError::Openssl(e));
    }
    unpacked?;
    let hash = payload.hasher.finish().map_err(UnpackError::Openssl)?;
    if hash != bundle.manifest().payload_sha256 {
        return Err(UnpackError::WrongHash);
    }
    check_exec(&target.join(&bundle.manifest().exec))
}

/// Gives all that is read to the hasher too.
struct Tee<R> {
    data: R,
    hasher: Hasher,
    /// Why the hasher could not be fed.
    failed: Option<io::Error>,
}

impl<R: Read> Read for Tee<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let got = self.data.read(out)?;
        if let Err(e) = self.hasher.write_all(&out[..got]) {
            self.failed = Some(e);
            return Err(io::Error::other("feeding openssl failed"));
        }
        Ok(got)
    }
}

/// Notes whether the end of the stream was reached.
struct Watch<R> {
    data: R,
    ended: bool,
}

impl<R: Read> Read for Watch<R> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let got = self.data.read(out)?;
        self.ended |= got == 0 && !out.is_empty();
        Ok(got)
    }
}

/// Goes through the `tar.gz` that `payload` gives, unpacking it if there is a
/// target. Gives the space it takes.
fn extract(payload: impl Read, target: Option<&Path>, limits: &Limits) -> Result<u64, UnpackError> {
    let mut stream = Watch {
        data: GzDecoder::new(payload),
        ended: false,
    };
    let space = write_entries(&mut stream, target, limits)?;
    // The crate also stops, without a word, where a cut archive ends.
    if stream.ended {
        return Err(UnpackError::Truncated);
    }
    // Reading to the end also checks the gzip trailer.
    let padding = io::copy(&mut stream.take(MAX_PADDING + 1), &mut io::sink())
        .map_err(UnpackError::Archive)?;
    if padding > MAX_PADDING {
        return Err(UnpackError::Archive(io::Error::other(
            "too much after the end of the archive",
        )));
    }
    Ok(space)
}

fn write_entries(
    stream: impl Read,
    target: Option<&Path>,
    limits: &Limits,
) -> Result<u64, UnpackError> {
    let mut tree = Tree {
        target,
        limits,
        entries: 0,
        bytes: 0,
        blocks: 0,
        made: HashMap::new(),
        listed: HashSet::new(),
    };
    // What a long-name or PAX record said of the entry after it.
    let mut record: Option<Option<Vec<u8>>> = None;
    let mut archive = tar::Archive::new(stream);
    // Raw, so that the crate reads no record into memory and hides no entry.
    for entry in archive.entries().map_err(UnpackError::Archive)?.raw(true) {
        let mut entry = entry.map_err(UnpackError::Archive)?;
        let kind = entry.header().entry_type();
        if kind.is_gnu_longname() || kind.is_pax_local_extensions() {
            if record.is_some() {
                return Err(UnpackError::BadRecord);
            }
            record = Some(read_record(&mut entry)?);
            continue;
        }
        if !kind.is_file() && !kind.is_dir() {
            return Err(UnpackError::BadType(kind.as_byte()));
        }
        let name = record
            .take()
            .flatten()
            .unwrap_or_else(|| entry.header().path_bytes().into_owned());
        let path = relative(&name, kind.is_dir())?;
        if kind.is_dir() {
            tree.folder(path)?;
        } else {
            let mode = entry.header().mode().map_err(UnpackError::Archive)?;
            let size = entry.size();
            tree.file(&path, mode, size, &mut entry)?;
        }
    }
    if record.is_some() {
        return Err(UnpackError::BadRecord);
    }
    Ok((tree.entries + tree.blocks).saturating_mul(BLOCK))
}

/// The name that a GNU long-name or a PAX record gives, if it gives one.
fn read_record<R: Read>(entry: &mut tar::Entry<R>) -> Result<Option<Vec<u8>>, UnpackError> {
    let size = entry.size();
    if size > MAX_RECORD {
        return Err(UnpackError::BadRecord);
    }
    let mut data = Vec::new();
    entry.read_to_end(&mut data).map_err(UnpackError::Archive)?;
    if data.len() as u64 != size {
        return Err(UnpackError::Truncated);
    }
    if entry.header().entry_type().is_gnu_longname() {
        if data.last() == Some(&0) {
            data.pop();
        }
        return Ok(Some(data));
    }
    let mut name = None;
    for field in tar::PaxExtensions::new(&data) {
        let field = field.map_err(|_| UnpackError::BadRecord)?;
        match field.key_bytes() {
            b"path" => name = Some(field.value_bytes().to_vec()),
            // These change nothing that is written. Others, such as `size` and
            // those of sparse files, would.
            b"mtime" | b"atime" | b"ctime" | b"uid" | b"gid" | b"uname" | b"gname" | b"comment" => {
            }
            _ => return Err(UnpackError::BadRecord),
        }
    }
    Ok(name)
}

/// An entry's name as a path below the target. It is empty for the target
/// itself, which only a folder may name.
fn relative(name: &[u8], folder: bool) -> Result<PathBuf, UnpackError> {
    let mut name = std::str::from_utf8(name).map_err(|_| UnpackError::BadName)?;
    if folder && (name == "." || name == "./") {
        return Ok(PathBuf::new());
    }
    while let Some(rest) = name.strip_prefix("./") {
        name = rest;
    }
    if folder {
        name = name.strip_suffix('/').unwrap_or(name);
    }
    if name.contains('\0') || name.split('/').any(|part| matches!(part, "" | "." | "..")) {
        return Err(UnpackError::BadName);
    }
    Ok(PathBuf::from(name))
}

/// What has been made below the target, or would be if there is none. Only
/// folders and regular files are, so no path below it leads elsewhere.
struct Tree<'a> {
    target: Option<&'a Path>,
    limits: &'a Limits,
    entries: u64,
    bytes: u64,
    /// The blocks that the files' contents take.
    blocks: u64,
    /// Every path made, and whether it is a folder.
    made: HashMap<PathBuf, bool>,
    /// The folders that have had their own entry.
    listed: HashSet<PathBuf>,
}

impl Tree<'_> {
    /// Makes the folder of a folder entry.
    fn folder(&mut self, path: PathBuf) -> Result<(), UnpackError> {
        if !path.as_os_str().is_empty() {
            self.parents(&path)?;
            match self.made.get(&path) {
                None => self.make_folder(&path)?,
                Some(true) => {}
                Some(false) => return Err(UnpackError::Duplicate),
            }
        }
        if !self.listed.insert(path) {
            return Err(UnpackError::Duplicate);
        }
        Ok(())
    }

    /// Makes the file of a file entry, which should hold `size` bytes.
    fn file(
        &mut self,
        path: &Path,
        mode: u32,
        size: u64,
        data: &mut impl Read,
    ) -> Result<(), UnpackError> {
        self.parents(path)?;
        self.count()?;
        if self.made.insert(path.to_path_buf(), false).is_some() {
            return Err(UnpackError::Duplicate);
        }
        let mut file = match self.target {
            Some(target) => Some(
                OpenOptions::new()
                    .write(true)
                    .create_new(true)
                    .mode(0o600)
                    .custom_flags(libc::O_NOFOLLOW)
                    .open(target.join(path))
                    .map_err(UnpackError::Io)?,
            ),
            None => None,
        };
        let mut buffer = [0; 16 * 1024];
        let mut written = 0;
        loop {
            let got = match data.read(&mut buffer) {
                Ok(0) => break,
                Ok(got) => got,
                Err(e) if e.kind() == io::ErrorKind::Interrupted => continue,
                Err(e) => return Err(UnpackError::Archive(e)),
            };
            if got as u64 > self.limits.bytes - self.bytes {
                return Err(UnpackError::TooMuchData);
            }
            if let Some(file) = &mut file {
                file.write_all(&buffer[..got]).map_err(UnpackError::Io)?;
            }
            self.bytes += got as u64;
            written += got as u64;
        }
        if written != size {
            return Err(UnpackError::Truncated);
        }
        self.blocks += written.div_ceil(BLOCK);
        let mode = if mode & 0o111 != 0 { 0o755 } else { 0o644 };
        file.map_or(Ok(()), |file| {
            file.set_permissions(Permissions::from_mode(mode))
                .map_err(UnpackError::Io)
        })
    }

    /// Makes the folders that `path` is in, where they are not there yet.
    fn parents(&mut self, path: &Path) -> Result<(), UnpackError> {
        let mut parent = PathBuf::new();
        for part in path.parent().into_iter().flatten() {
            parent.push(part);
            match self.made.get(&parent) {
                None => self.make_folder(&parent)?,
                Some(true) => {}
                Some(false) => return Err(UnpackError::NotAFolder),
            }
        }
        Ok(())
    }

    fn make_folder(&mut self, path: &Path) -> Result<(), UnpackError> {
        self.count()?;
        self.made.insert(path.to_path_buf(), true);
        let Some(target) = self.target else {
            return Ok(());
        };
        let path = target.join(path);
        DirBuilder::new().create(&path).map_err(UnpackError::Io)?;
        set_mode(&path, 0o755)
    }

    /// Counts one more file or folder, before it is made.
    fn count(&mut self) -> Result<(), UnpackError> {
        if self.entries >= self.limits.entries {
            return Err(UnpackError::TooManyEntries);
        }
        self.entries += 1;
        Ok(())
    }
}

/// Sets the mode, whatever the umask made it.
fn set_mode(path: &Path, mode: u32) -> Result<(), UnpackError> {
    fs::set_permissions(path, Permissions::from_mode(mode)).map_err(UnpackError::Io)
}

/// The manifest's `exec` must be a file that may be run.
fn check_exec(path: &Path) -> Result<(), UnpackError> {
    use io::ErrorKind::{NotADirectory, NotFound};
    match fs::symlink_metadata(path) {
        Ok(found) if !found.is_file() => Err(UnpackError::MissingExec),
        Ok(found) if found.permissions().mode() & 0o111 == 0 => Err(UnpackError::NotExecutable),
        Ok(_) => Ok(()),
        Err(e) if matches!(e.kind(), NotFound | NotADirectory) => Err(UnpackError::MissingExec),
        Err(e) => Err(UnpackError::Io(e)),
    }
}
