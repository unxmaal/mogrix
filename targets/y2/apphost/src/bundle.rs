//! Checking a `.run` file, and running `openssl` to do it.

use crate::manifest::Manifest;
use std::fs::{self, DirBuilder, File, OpenOptions};
use std::io::{self, Read, Write};
use std::os::unix::fs::{DirBuilderExt, FileExt, OpenOptionsExt};
use std::path::{Path, PathBuf};
use std::process::{Child, Command, ExitStatus, Stdio};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::thread;
use std::time::{Duration, Instant, SystemTime, UNIX_EPOCH};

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
/// How long `openssl` may take to check a signature.
const VERIFY_LIMIT: Duration = Duration::from_secs(5);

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

impl std::fmt::Display for BundleError {
    fn fmt(&self, f: &mut std::fmt::Formatter<'_>) -> std::fmt::Result {
        match self {
            BundleError::Io(e) => write!(f, "cannot read the app file: {e}"),
            BundleError::Key(e) => write!(f, "cannot read the signing key: {e}"),
            BundleError::NotRegular => f.write_str("that is not a plain file"),
            BundleError::TooShort => f.write_str("that is not a complete app file"),
            BundleError::BadSignature => {
                f.write_str("the app is not signed with this player's key, or it was changed")
            }
            BundleError::Manifest(e) => e.fmt(f),
            BundleError::WrongSize { .. } => {
                f.write_str("the app file is damaged: its size is wrong")
            }
            BundleError::WrongHash => {
                f.write_str("the app file is damaged: its contents were changed")
            }
            BundleError::Openssl(e) => write!(f, "cannot check the app file: {e}"),
        }
    }
}

impl std::error::Error for BundleError {}

/// A `.run` file that has passed every check.
///
/// The file is opened once, so what is done to its path afterwards has no
/// effect. Its bytes are not copied: a process that may write the file can
/// still change the payload in place after the check.
#[derive(Debug)]
pub struct Bundle {
    file: File,
    manifest: Manifest,
    manifest_bytes: Vec<u8>,
    openssl: PathBuf,
}

impl Bundle {
    /// Checks the file at `path` against the public key at `key`.
    pub fn open(path: &Path, key: &Path) -> Result<Bundle, BundleError> {
        Bundle::open_with(path, key, Path::new(OPENSSL))
    }

    /// Checks what `open` checks except the payload's hash, reading only the
    /// first 16384 bytes. What it gives cannot be installed.
    pub fn header(path: &Path, key: &Path) -> Result<Manifest, BundleError> {
        check_header(path, key, Path::new(OPENSSL)).map(|header| header.manifest)
    }

    /// `open` with another `openssl` program, for tests.
    ///
    /// The checks are made in this order, and nothing in the file is parsed
    /// before the signature has verified: length, signature, manifest, payload
    /// size, payload hash. The stub is never looked at.
    pub fn open_with(path: &Path, key: &Path, openssl: &Path) -> Result<Bundle, BundleError> {
        let Header {
            file,
            manifest,
            manifest_bytes,
        } = check_header(path, key, openssl)?;
        let bundle = Bundle {
            file,
            manifest,
            manifest_bytes,
            openssl: openssl.to_path_buf(),
        };
        let hash = sha256(openssl, bundle.payload()).map_err(BundleError::Openssl)?;
        if hash != bundle.manifest.payload_sha256 {
            return Err(BundleError::WrongHash);
        }
        Ok(bundle)
    }

    pub fn manifest(&self) -> &Manifest {
        &self.manifest
    }

    /// The signed manifest bytes, padding included.
    pub fn manifest_bytes(&self) -> &[u8] {
        &self.manifest_bytes
    }

    /// Starts another hash, with the `openssl` that checked the file.
    pub(crate) fn hasher(&self) -> io::Result<Hasher> {
        Hasher::new(&self.openssl)
    }

    /// The payload, from its first byte. Each reader keeps its own place.
    ///
    /// It gives no more than the signed size, and fails if the file has become
    /// shorter. It does not hash the bytes again.
    pub fn payload(&self) -> impl Read + Send + '_ {
        Payload {
            file: &self.file,
            offset: HEADER_LEN as u64,
            remaining: self.manifest.payload_size,
        }
    }
}

/// A file whose first `HEADER_LEN` bytes and length have passed every check.
struct Header {
    file: File,
    manifest: Manifest,
    manifest_bytes: Vec<u8>,
}

/// Every check but that of the payload's hash. Nothing of the payload is read.
fn check_header(path: &Path, key: &Path, openssl: &Path) -> Result<Header, BundleError> {
    let (file, len) = open_regular(path)?;
    let payload_len = len
        .checked_sub(HEADER_LEN as u64)
        .ok_or(BundleError::TooShort)?;

    let mut header = vec![0; HEADER_LEN];
    file.read_exact_at(&mut header, 0)
        .map_err(BundleError::Io)?;
    let manifest_bytes = header.split_off(STUB_LEN + SIGNATURE_LEN);
    let signature = header.split_off(STUB_LEN);
    verify(openssl, key, &signature, &manifest_bytes)?;

    let manifest = Manifest::parse(&manifest_bytes).map_err(BundleError::Manifest)?;
    if manifest.payload_size != payload_len {
        return Err(BundleError::WrongSize {
            expected: manifest.payload_size,
            actual: payload_len,
        });
    }
    Ok(Header {
        file,
        manifest,
        manifest_bytes,
    })
}

/// Reads by position, so that the file's own position is never used.
struct Payload<'a> {
    file: &'a File,
    offset: u64,
    remaining: u64,
}

impl Read for Payload<'_> {
    fn read(&mut self, out: &mut [u8]) -> io::Result<usize> {
        let want = usize::try_from(self.remaining).map_or(out.len(), |left| left.min(out.len()));
        if want == 0 {
            return Ok(0);
        }
        let got = self.file.read_at(&mut out[..want], self.offset)?;
        if got == 0 {
            return Err(io::ErrorKind::UnexpectedEof.into());
        }
        self.offset += got as u64;
        self.remaining -= got as u64;
        Ok(got)
    }
}

/// Opens a regular file, not through a link, and gives its length.
pub fn open_regular(path: &Path) -> Result<(File, u64), BundleError> {
    // O_NONBLOCK so that opening a pipe returns at once, to be refused below.
    let file = OpenOptions::new()
        .read(true)
        .custom_flags(libc::O_NOFOLLOW | libc::O_CLOEXEC | libc::O_NONBLOCK)
        .open(path)
        .map_err(|e| match e.raw_os_error() {
            Some(libc::ELOOP) => BundleError::NotRegular,
            _ => BundleError::Io(e),
        })?;
    let metadata = file.metadata().map_err(BundleError::Io)?;
    if !metadata.is_file() {
        return Err(BundleError::NotRegular);
    }
    Ok((file, metadata.len()))
}

/// Has `openssl` check the signature of `message`.
fn verify(openssl: &Path, key: &Path, signature: &[u8], message: &[u8]) -> Result<(), BundleError> {
    // openssl's exit status does not tell a missing key from a bad signature.
    File::open(key).map_err(BundleError::Key)?;
    // Ed25519 needs the whole message in a file of known size.
    let dir = PrivateDir::new().map_err(BundleError::Openssl)?;
    let signature = dir
        .write("signature", signature)
        .map_err(BundleError::Openssl)?;
    let message = dir
        .write("message", message)
        .map_err(BundleError::Openssl)?;
    let mut command = openssl_command(openssl);
    command
        .args(["pkeyutl", "-verify", "-pubin", "-rawin", "-inkey"])
        .arg(key)
        .arg("-in")
        .arg(message)
        .arg("-sigfile")
        .arg(signature);
    let status = status_within(command, VERIFY_LIMIT).map_err(BundleError::Openssl)?;
    match status.code() {
        Some(0) => Ok(()),
        Some(_) => Err(BundleError::BadSignature),
        None => Err(BundleError::Openssl(io::Error::other(format!(
            "openssl pkeyutl: {status}"
        )))),
    }
}

/// The exit status of `command`, which is killed if it runs longer than `limit`.
fn status_within(mut command: Command, limit: Duration) -> io::Result<ExitStatus> {
    let mut child = command.spawn()?;
    let start = Instant::now();
    loop {
        match child.try_wait() {
            Ok(Some(status)) => return Ok(status),
            Ok(None) if start.elapsed() < limit => thread::sleep(Duration::from_millis(2)),
            other => {
                let _ = child.kill();
                let _ = child.wait();
                return Err(other
                    .err()
                    .unwrap_or_else(|| io::ErrorKind::TimedOut.into()));
            }
        }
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
pub(crate) fn sha256(openssl: &Path, mut data: impl Read) -> io::Result<String> {
    let mut hasher = Hasher::new(openssl)?;
    io::copy(&mut data, &mut hasher)?;
    hasher.finish()
}

/// A running `openssl dgst`, to be fed with what is written here. It is always
/// waited for.
///
/// It prints nothing before its input ends, so feeding it cannot stall.
pub(crate) struct Hasher(Option<Child>);

impl Hasher {
    fn new(openssl: &Path) -> io::Result<Hasher> {
        let child = openssl_command(openssl)
            .args(["dgst", "-sha256", "-r"])
            .stdin(Stdio::piped())
            .stdout(Stdio::piped())
            .spawn()?;
        Ok(Hasher(Some(child)))
    }

    /// The SHA-256 of all that was written, as 64 lower-case hex digits.
    pub(crate) fn finish(mut self) -> io::Result<String> {
        let child = self.0.take().ok_or(io::ErrorKind::BrokenPipe)?;
        // This closes the input first.
        let output = child.wait_with_output()?;
        if !output.status.success() {
            return Err(io::Error::other(format!("openssl dgst: {}", output.status)));
        }
        output
            .stdout
            .split(|&b| b == b' ')
            .next()
            .filter(|hex| {
                hex.len() == 64 && hex.iter().all(|b| matches!(b, b'0'..=b'9' | b'a'..=b'f'))
            })
            .and_then(|hex| String::from_utf8(hex.to_vec()).ok())
            .ok_or_else(|| io::Error::other("openssl dgst gave no hash"))
    }

    fn input(&mut self) -> io::Result<&mut std::process::ChildStdin> {
        self.0
            .as_mut()
            .and_then(|child| child.stdin.as_mut())
            .ok_or_else(|| io::ErrorKind::BrokenPipe.into())
    }
}

impl Write for Hasher {
    fn write(&mut self, bytes: &[u8]) -> io::Result<usize> {
        self.input()?.write(bytes)
    }

    fn flush(&mut self) -> io::Result<()> {
        self.input()?.flush()
    }
}

impl Drop for Hasher {
    fn drop(&mut self) {
        if let Some(mut child) = self.0.take() {
            drop(child.stdin.take());
            let _ = child.wait();
        }
    }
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
                std::env::temp_dir().join(format!("mogrix-run-{}-{n}-{nanos}", std::process::id()));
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
