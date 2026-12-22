//! Checking a `.run` file, and running `openssl` to do it.

use crate::manifest::Manifest;
use std::fs::{self, DirBuilder, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Command, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{SystemTime, UNIX_EPOCH};

/// Where the signature starts: the length of the `sh` stub.
pub(crate) const STUB_LEN: usize = 8192;
/// The length of an Ed25519 signature.
pub(crate) const SIGNATURE_LEN: usize = 64;
/// The length of the signed manifest, with its padding.
pub(crate) const MANIFEST_LEN: usize = 8128;
/// Where the payload starts.
pub(crate) const HEADER_LEN: usize = STUB_LEN + SIGNATURE_LEN + MANIFEST_LEN;

/// The `openssl` used on the player and by `Bundle::open`.
pub(crate) const OPENSSL: &str = "/usr/bin/openssl";

/// Why a `.run` file was refused.
#[derive(Debug)]
pub enum BundleError {
    /// The file could not be opened or read.
    Io(io::Error),
    /// The public key file could not be opened.
    Key(io::Error),
    /// The path is a link, a folder, a pipe or anything but a regular file.
    NotRegular,
    /// Shorter than the 16384 bytes before the payload.
    TooShort,
    /// The key did not sign these manifest bytes.
    BadSignature,
    /// Signed, but the manifest breaks a rule.
    Manifest(crate::manifest::ManifestError),
    /// The payload is not as long as the manifest says.
    WrongSize { expected: u64, actual: u64 },
    /// The payload does not have the manifest's SHA-256.
    WrongHash,
    /// `openssl` could not be run, or did not do its job.
    Openssl(io::Error),
}

/// A `.run` file that has passed every check.
#[derive(Debug)]
pub struct Bundle {}

impl Bundle {
    /// Checks the file at `path` against the public key at `key`.
    pub fn open(path: &Path, key: &Path) -> Result<Bundle, BundleError> {
        Bundle::open_with(path, key, Path::new(OPENSSL))
    }

    /// `open` with another `openssl` program, for tests.
    pub fn open_with(_path: &Path, _key: &Path, _openssl: &Path) -> Result<Bundle, BundleError> {
        todo!()
    }

    pub fn manifest(&self) -> &Manifest {
        todo!()
    }

    /// The signed manifest bytes, padding included.
    pub fn manifest_bytes(&self) -> &[u8] {
        todo!()
    }

    /// The payload, from its first byte.
    pub fn payload(&self) -> impl Read + '_ {
        io::empty()
    }
}

/// `openssl` with nothing inherited from the environment, so that
/// `OPENSSL_CONF` and the like cannot change what it does.
pub(crate) fn openssl_command(openssl: &Path) -> Command {
    let mut command = Command::new(openssl);
    command
        .env_clear()
        .env("PATH", "/usr/bin:/bin")
        .stdin(Stdio::null())
        .stdout(Stdio::null())
        .stderr(Stdio::null());
    command
}

/// The SHA-256 of all that `data` gives, as 64 lower-case hex digits.
pub(crate) fn sha256(openssl: &Path, mut data: impl Read + Send) -> io::Result<String> {
    let mut child = openssl_command(openssl)
        .args(["dgst", "-sha256", "-r"])
        .stdin(Stdio::piped())
        .stdout(Stdio::piped())
        .spawn()?;
    let stdin = child.stdin.take();
    // Feed and collect at once, so that neither pipe can fill and stall both.
    let (fed, output) = std::thread::scope(|scope| {
        let feeder = scope.spawn(move || -> io::Result<()> {
            let mut stdin = stdin.ok_or(io::ErrorKind::BrokenPipe)?;
            io::copy(&mut data, &mut stdin)?;
            stdin.flush()
        });
        let output = child.wait_with_output();
        (feeder.join(), output)
    });
    let output = output?;
    fed.map_err(|_| io::Error::other("feeding openssl failed"))??;
    if !output.status.success() {
        return Err(io::Error::other(format!("openssl dgst: {}", output.status)));
    }
    output
        .stdout
        .split(|&b| b == b' ')
        .next()
        .filter(|hex| hex.len() == 64 && hex.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f')))
        .and_then(|hex| String::from_utf8(hex.to_vec()).ok())
        .ok_or_else(|| io::Error::other("openssl dgst gave no hash"))
}

/// A new folder that only this user can enter, removed with its files when
/// dropped.
#[derive(Debug)]
pub(crate) struct PrivateDir(PathBuf);

impl PrivateDir {
    pub(crate) fn new() -> io::Result<PrivateDir> {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let mut taken = io::Error::from(io::ErrorKind::AlreadyExists);
        for _ in 0..100 {
            let n = NEXT.fetch_add(1, Ordering::Relaxed);
            let nanos = SystemTime::now()
                .duration_since(UNIX_EPOCH)
                .map_or(0, |d| d.subsec_nanos());
            let path =
                std::env::temp_dir().join(format!("mogrix-key-{}-{n}-{nanos}", std::process::id()));
            match DirBuilder::new().mode(0o700).create(&path) {
                Ok(()) => return Ok(PrivateDir(path)),
                Err(e) if e.kind() == io::ErrorKind::AlreadyExists => taken = e,
                Err(e) => return Err(e),
            }
        }
        Err(taken)
    }

    pub(crate) fn path(&self, name: &str) -> PathBuf {
        self.0.join(name)
    }

    /// Makes a new file, mode 600, that holds `bytes`.
    pub(crate) fn write(&self, name: &str, bytes: &[u8]) -> io::Result<PathBuf> {
        let path = self.path(name);
        OpenOptions::new()
            .write(true)
            .create_new(true)
            .mode(0o600)
            .open(&path)?
            .write_all(bytes)?;
        Ok(path)
    }
}

impl Drop for PrivateDir {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}
