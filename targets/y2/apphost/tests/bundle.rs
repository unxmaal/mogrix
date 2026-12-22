use mogrix_apphost::bundle::{Bundle, BundleError};
use mogrix_apphost::manifest::ManifestError;
use mogrix_apphost::testkit::{Builder, TestKey};
use std::fs;
use std::io::{ErrorKind, Read};
use std::os::unix::fs::symlink;
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

const SIGNATURE: usize = 8192;
const MANIFEST: usize = 8256;
const PAYLOAD: usize = 16384;

/// A folder for one test, removed when dropped.
struct Folder(PathBuf);

impl Folder {
    fn new() -> Folder {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let path = std::env::temp_dir().join(format!("bundle-{}-{n}", std::process::id()));
        fs::create_dir(&path).unwrap();
        Folder(path)
    }

    fn file(&self, name: &str, bytes: &[u8]) -> PathBuf {
        let path = self.0.join(name);
        fs::write(&path, bytes).unwrap();
        path
    }

    /// An executable `sh` script to stand in for openssl. Another process writes
    /// it, so no thread here ever holds it open for writing when one forks.
    fn program(&self, name: &str, body: &str) -> PathBuf {
        let path = self.0.join(name);
        let status = Command::new("/bin/sh")
            .args([
                "-c",
                "printf '#!/bin/sh\\n%s\\n' \"$1\" >\"$2\" && chmod 700 \"$2\"",
                "sh",
            ])
            .arg(body)
            .arg(&path)
            .status()
            .unwrap();
        assert!(status.success());
        path
    }
}

impl Drop for Folder {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.0);
    }
}

fn builder() -> Builder {
    Builder::new()
        .id("lbreakouthd")
        .version("1.2.4")
        .exec("bin/lbreakouthd")
        .file("bin/lbreakouthd", b"#!/bin/sh\n")
        .file("share/level", b"level one\n")
}

fn refused(path: &Path, key: &TestKey) -> BundleError {
    Bundle::open(path, key.public()).expect_err("bundle should be refused")
}

fn read_payload(bundle: &Bundle) -> Vec<u8> {
    let mut out = Vec::new();
    bundle.payload().read_to_end(&mut out).unwrap();
    out
}

#[test]
fn good_bundle_verifies() {
    let dir = Folder::new();
    let key = TestKey::new().unwrap();
    let bytes = builder().arch("x86_64").build(&key).unwrap();
    let path = dir.file("good.run", &bytes);

    let bundle = Bundle::open(&path, key.public()).expect("good bundle should verify");
    let manifest = bundle.manifest();
    assert_eq!(manifest.id, "lbreakouthd");
    assert_eq!(manifest.version, "1.2.4");
    assert_eq!(manifest.arch, "x86_64");
    assert_eq!(manifest.exec, "bin/lbreakouthd");
    assert_eq!(bundle.manifest_bytes(), &bytes[MANIFEST..PAYLOAD]);
    assert_eq!(read_payload(&bundle), bytes[PAYLOAD..]);

    let payload = read_payload(&bundle);
    let mut tar = tar::Archive::new(flate2::read::GzDecoder::new(payload.as_slice()));
    let files: Vec<(String, u32)> = tar
        .entries()
        .unwrap()
        .map(|entry| {
            let entry = entry.unwrap();
            let path = entry.path().unwrap().display().to_string();
            (path, entry.header().mode().unwrap())
        })
        .collect();
    assert_eq!(
        files,
        [
            ("bin/lbreakouthd".to_string(), 0o755),
            ("share/level".to_string(), 0o644)
        ]
    );
}

#[test]
fn payload_starts_again_and_readers_are_independent() {
    let dir = Folder::new();
    let key = TestKey::new().unwrap();
    let bytes = builder().build(&key).unwrap();
    let bundle = Bundle::open(&dir.file("good.run", &bytes), key.public()).unwrap();

    let mut first = bundle.payload();
    let mut head = [0; 10];
    first.read_exact(&mut head).unwrap();
    assert_eq!(read_payload(&bundle), bytes[PAYLOAD..]);
    let mut rest = Vec::new();
    first.read_to_end(&mut rest).unwrap();
    assert_eq!([&head[..], &rest].concat(), bytes[PAYLOAD..]);
}

#[test]
fn swapping_the_path_does_not_change_the_payload() {
    let dir = Folder::new();
    let key = TestKey::new().unwrap();
    let bytes = builder().build(&key).unwrap();
    let path = dir.file("good.run", &bytes);
    let bundle = Bundle::open(&path, key.public()).unwrap();

    let other = dir.file("other.run", &vec![7; bytes.len()]);
    fs::rename(other, &path).unwrap();

    assert_eq!(read_payload(&bundle), bytes[PAYLOAD..]);
}

#[test]
fn a_payload_cut_short_after_the_check_is_an_error() {
    let dir = Folder::new();
    let key = TestKey::new().unwrap();
    let bytes = builder().build(&key).unwrap();
    let path = dir.file("good.run", &bytes);
    let bundle = Bundle::open(&path, key.public()).unwrap();

    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.set_len(bytes.len() as u64 - 1).unwrap();

    let error = bundle.payload().read_to_end(&mut Vec::new()).unwrap_err();
    assert_eq!(error.kind(), ErrorKind::UnexpectedEof);
}

#[test]
fn changed_manifest_is_refused() {
    let dir = Folder::new();
    let key = TestKey::new().unwrap();
    let good = builder().build(&key).unwrap();

    // Still a good manifest, with another id.
    let mut renamed = good.clone();
    let at = MANIFEST
        + good[MANIFEST..PAYLOAD]
            .windows(11)
            .position(|w| w == b"lbreakouthd")
            .unwrap();
    renamed[at] = b'k';
    // Not a manifest at all: the signature must be looked at first.
    let mut garbage = good.clone();
    garbage[MANIFEST] = b'x';
    let mut signature = good.clone();
    signature[SIGNATURE] ^= 1;
    let mut padding = good;
    padding[PAYLOAD - 1] = b' ';

    for (name, bytes) in [
        ("renamed", renamed),
        ("garbage", garbage),
        ("signature", signature),
        ("padding", padding),
    ] {
        let error = refused(&dir.file(name, &bytes), &key);
        assert!(
            matches!(error, BundleError::BadSignature),
            "{name}: {error:?}"
        );
    }
}

#[test]
fn a_signed_bad_manifest_is_refused() {
    let dir = Folder::new();
    let key = TestKey::new().unwrap();
    let bytes = builder().arch("armv7hf").build(&key).unwrap();
    let error = refused(&dir.file("arch.run", &bytes), &key);
    assert!(
        matches!(error, BundleError::Manifest(ManifestError::WrongArch)),
        "{error:?}"
    );
}

#[test]
fn changed_payload_is_refused() {
    let dir = Folder::new();
    let key = TestKey::new().unwrap();
    let mut bytes = builder().build(&key).unwrap();
    *bytes.last_mut().unwrap() ^= 1;
    let error = refused(&dir.file("changed.run", &bytes), &key);
    assert!(matches!(error, BundleError::WrongHash), "{error:?}");
}

#[test]
fn a_wrong_signed_size_or_hash_is_refused() {
    let dir = Folder::new();
    let key = TestKey::new().unwrap();

    let bytes = builder()
        .payload(b"abc")
        .payload_size(4)
        .build(&key)
        .unwrap();
    let error = refused(&dir.file("size.run", &bytes), &key);
    assert!(
        matches!(
            error,
            BundleError::WrongSize {
                expected: 4,
                actual: 3
            }
        ),
        "{error:?}"
    );

    let bytes = builder()
        .payload_sha256(&"0".repeat(64))
        .build(&key)
        .unwrap();
    let error = refused(&dir.file("hash.run", &bytes), &key);
    assert!(matches!(error, BundleError::WrongHash), "{error:?}");
}

#[test]
fn other_key_is_refused() {
    let dir = Folder::new();
    let key = TestKey::new().unwrap();
    let other = TestKey::new().unwrap();
    let path = dir.file("other.run", &builder().build(&other).unwrap());
    let error = refused(&path, &key);
    assert!(matches!(error, BundleError::BadSignature), "{error:?}");
}

#[test]
fn a_missing_key_is_an_error() {
    let dir = Folder::new();
    let key = TestKey::new().unwrap();
    let path = dir.file("good.run", &builder().build(&key).unwrap());
    let error = Bundle::open(&path, &dir.0.join("no-key")).unwrap_err();
    assert!(
        matches!(&error, BundleError::Key(e) if e.kind() == ErrorKind::NotFound),
        "{error:?}"
    );
}

#[test]
fn short_file_is_refused() {
    let dir = Folder::new();
    let key = TestKey::new().unwrap();
    let bytes = builder().build(&key).unwrap();
    for len in [0, SIGNATURE, MANIFEST, PAYLOAD - 1] {
        let error = refused(&dir.file("short.run", &bytes[..len]), &key);
        assert!(matches!(error, BundleError::TooShort), "{len}: {error:?}");
    }
    // The whole header and no payload is long enough to be checked.
    let error = refused(&dir.file("short.run", &bytes[..PAYLOAD]), &key);
    assert!(
        matches!(error, BundleError::WrongSize { actual: 0, .. }),
        "{error:?}"
    );
}

#[test]
fn extra_bytes_are_refused() {
    let dir = Folder::new();
    let key = TestKey::new().unwrap();
    let bytes = builder().trailing(b"\n").build(&key).unwrap();
    let size = (bytes.len() - PAYLOAD) as u64;
    let error = refused(&dir.file("extra.run", &bytes), &key);
    assert!(
        matches!(error, BundleError::WrongSize { expected, actual }
            if actual == size && expected == size - 1),
        "{error:?}"
    );
}

#[test]
fn only_a_regular_file_is_opened() {
    let dir = Folder::new();
    let key = TestKey::new().unwrap();
    let good = dir.file("good.run", &builder().build(&key).unwrap());
    let link = dir.0.join("link.run");
    symlink(&good, &link).unwrap();
    // Opening a pipe to read it would wait for a writer.
    let pipe = dir.0.join("pipe.run");
    assert!(Command::new("mkfifo")
        .arg(&pipe)
        .status()
        .unwrap()
        .success());

    for path in [&link, &pipe, &dir.0] {
        let error = refused(path, &key);
        assert!(
            matches!(error, BundleError::NotRegular),
            "{path:?}: {error:?}"
        );
    }
    let error = refused(&dir.0.join("absent"), &key);
    assert!(
        matches!(&error, BundleError::Io(e) if e.kind() == ErrorKind::NotFound),
        "{error:?}"
    );
}

#[test]
fn missing_openssl_is_an_error() {
    let dir = Folder::new();
    let key = TestKey::new().unwrap();
    let path = dir.file("good.run", &builder().build(&key).unwrap());
    let error = Bundle::open_with(&path, key.public(), &dir.0.join("openssl")).unwrap_err();
    assert!(
        matches!(&error, BundleError::Openssl(e) if e.kind() == ErrorKind::NotFound),
        "{error:?}"
    );
}

#[test]
fn openssl_dying_while_it_is_fed_is_an_error() {
    let dir = Folder::new();
    let key = TestKey::new().unwrap();
    // More than a pipe holds.
    let bytes = builder().payload(&vec![0; 1 << 20]).build(&key).unwrap();
    let path = dir.file("big.run", &bytes);
    let program = dir.program("openssl", "[ \"$1\" = pkeyutl ] && exit 0\nexit 1");
    let error = Bundle::open_with(&path, key.public(), &program).unwrap_err();
    assert!(matches!(error, BundleError::Openssl(_)), "{error:?}");
}

#[test]
fn openssl_gets_private_files_and_a_clean_environment() {
    let dir = Folder::new();
    let key = TestKey::new().unwrap();
    let path = dir.file("good.run", &builder().build(&key).unwrap());
    let seen = dir.0.join("seen");
    // Records what it was given, then says the signature is bad.
    let program = dir.program(
        "openssl",
        &format!(
            "exec >'{}'\n\
             while [ $# -gt 0 ]; do\n\
             case $1 in -in|-sigfile) echo \"file $(stat -c '%a %s %n' \"$2\")\"; \
             echo \"folder $(stat -c '%a' \"${{2%/*}}\")\";; esac\n\
             shift\n\
             done\n\
             env\n\
             exit 1",
            seen.display()
        ),
    );

    let error = Bundle::open_with(&path, key.public(), &program).unwrap_err();
    assert!(matches!(error, BundleError::BadSignature), "{error:?}");

    let seen = fs::read_to_string(seen).unwrap();
    let files: Vec<Vec<&str>> = seen
        .lines()
        .filter_map(|line| line.strip_prefix("file "))
        .map(|line| line.splitn(3, ' ').collect())
        .collect();
    let mut sizes: Vec<&str> = files.iter().map(|f| f[1]).collect();
    sizes.sort_unstable();
    assert_eq!(sizes, ["64", "8128"], "{seen}");
    for file in &files {
        assert_eq!(file[0], "600", "{seen}");
        let file = Path::new(file[2]);
        assert!(!file.exists(), "{file:?} was left behind");
        assert!(
            !file.parent().unwrap().exists(),
            "folder of {file:?} was left"
        );
    }
    assert_eq!(
        seen.lines().filter(|l| *l == "folder 700").count(),
        2,
        "{seen}"
    );
    // HOME is set for this test, so it shows whether anything came through.
    assert!(std::env::var_os("HOME").is_some());
    assert!(!seen.lines().any(|l| l.starts_with("HOME=")), "{seen}");
}

#[test]
fn stub_is_never_run() {
    let dir = Folder::new();
    let key = TestKey::new().unwrap();
    let marker = dir.0.join("marker");
    let stub = format!("#!/bin/sh\n: >'{}'\nexit 0\n", marker.display());
    let bytes = builder().stub(stub.as_bytes()).build(&key).unwrap();
    let path = dir.file("stub.run", &bytes);

    let bundle = Bundle::open(&path, key.public()).expect("the stub is not signed");
    read_payload(&bundle);
    assert!(!marker.exists(), "checking the file ran its stub");

    // The same stub does make its marker when it is run.
    let status = Command::new("/bin/sh").arg(&path).status().unwrap();
    assert!(status.success());
    assert!(marker.exists());
}
