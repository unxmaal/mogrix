#![cfg(feature = "testkit")]

use mogrix_apphost::bundle::Bundle;
use mogrix_apphost::testkit::{Builder, TestKey};
use mogrix_apphost::unpack::{unpack, Limits, UnpackError};
use std::fs;
use std::io::{ErrorKind, Write};
use std::os::unix::fs::{FileExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};

const PAYLOAD: u64 = 16384;
const EXEC: &str = "bin/testapp";

const FILE: u8 = b'0';
const HARD_LINK: u8 = b'1';
const SYMLINK: u8 = b'2';
const FOLDER: u8 = b'5';
const LONG_NAME: u8 = b'L';
const PAX: u8 = b'x';

/// One tar entry, with a header written byte by byte so that any name and type
/// can be given.
fn entry(name: &[u8], kind: u8, mode: u32, link: &[u8], data: &[u8]) -> Vec<u8> {
    let mut header = tar::Header::new_gnu();
    header.set_mode(mode);
    header.set_size(data.len() as u64);
    header.set_uid(0);
    header.set_gid(0);
    header.set_mtime(0);
    header.as_mut_bytes()[..name.len()].copy_from_slice(name);
    header.as_mut_bytes()[156] = kind;
    header.as_mut_bytes()[157..157 + link.len()].copy_from_slice(link);
    header.set_cksum();
    let mut out = header.as_bytes().to_vec();
    out.extend(data);
    out.resize(out.len().div_ceil(512) * 512, 0);
    out
}

fn file(name: &str, data: &[u8]) -> Vec<u8> {
    entry(name.as_bytes(), FILE, 0o644, b"", data)
}

fn folder(name: &str) -> Vec<u8> {
    entry(name.as_bytes(), FOLDER, 0o755, b"", b"")
}

fn exec() -> Vec<u8> {
    entry(EXEC.as_bytes(), FILE, 0o755, b"", b"run")
}

/// A GNU record that names the next entry.
fn long_name(name: &[u8]) -> Vec<u8> {
    let mut data = name.to_vec();
    data.push(0);
    entry(b"././@LongLink", LONG_NAME, 0o644, b"", &data)
}

/// A PAX record for the next entry.
fn pax(key: &str, value: &[u8]) -> Vec<u8> {
    let rest = key.len() + value.len() + 3; // space, '=', newline
    let mut len = rest;
    while len != rest + len.to_string().len() {
        len = rest + len.to_string().len();
    }
    let mut data = format!("{len} {key}=").into_bytes();
    data.extend(value);
    data.push(b'\n');
    entry(b"pax", PAX, 0o644, b"", &data)
}

/// The entries, then the end of the archive.
fn tar_of(entries: &[Vec<u8>]) -> Vec<u8> {
    let mut out = entries.concat();
    out.resize(out.len() + 1024, 0);
    out
}

fn gzip(data: &[u8]) -> Vec<u8> {
    let mut gz = flate2::write::GzEncoder::new(Vec::new(), flate2::Compression::default());
    gz.write_all(data).unwrap();
    gz.finish().unwrap()
}

/// A folder for one test, removed when dropped. The target goes in `outer`,
/// beside a file that must not be touched.
struct Test {
    dir: PathBuf,
    key: TestKey,
}

impl Test {
    fn new() -> Test {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("unpack-{}-{n}", std::process::id()));
        fs::create_dir(&dir).unwrap();
        fs::create_dir(dir.join("outer")).unwrap();
        fs::write(dir.join("outer/sentinel"), b"untouched").unwrap();
        Test {
            dir,
            key: TestKey::new().unwrap(),
        }
    }

    fn target(&self) -> PathBuf {
        self.dir.join("outer/target")
    }

    fn open(&self, builder: &Builder) -> (PathBuf, Bundle) {
        let path = self.dir.join("test.run");
        builder.write(&self.key, &path).unwrap();
        let bundle = Bundle::open(&path, self.key.public()).unwrap();
        (path, bundle)
    }

    fn unpack(&self, builder: &Builder, limits: &Limits) -> Result<(), UnpackError> {
        let (_, bundle) = self.open(builder);
        unpack(&bundle, &self.target(), limits)
    }

    /// The error from unpacking, after which there is no target.
    fn refused_with(&self, builder: &Builder, limits: &Limits) -> UnpackError {
        let error = self
            .unpack(builder, limits)
            .expect_err("the archive should be refused");
        assert!(
            self.target().symlink_metadata().is_err(),
            "the target was left: {error:?}"
        );
        error
    }

    fn refused(&self, entries: &[Vec<u8>]) -> UnpackError {
        self.refused_with(&tar_builder(&tar_of(entries)), &Limits::default())
    }

    fn accepted(&self, builder: &Builder, limits: &Limits) {
        self.unpack(builder, limits).expect("should unpack");
        fs::remove_dir_all(self.target()).unwrap();
    }

    /// An executable `sh` script to stand in for openssl. Another process writes
    /// it, so no thread here ever holds it open for writing when one forks.
    fn program(&self, name: &str, body: &str) -> PathBuf {
        let path = self.dir.join(name);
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

impl Drop for Test {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn tar_builder(tar: &[u8]) -> Builder {
    Builder::new().exec(EXEC).tar(tar)
}

fn good() -> Builder {
    Builder::new()
        .exec(EXEC)
        .file(EXEC, b"run")
        .file("share/level", b"level one\n")
}

fn mode(path: &Path) -> u32 {
    fs::symlink_metadata(path).unwrap().permissions().mode() & 0o7777
}

/// Every path under `dir`, with its mode and contents.
fn snapshot(dir: &Path) -> Vec<(PathBuf, u32, Vec<u8>)> {
    let mut out = Vec::new();
    let mut folders = vec![dir.to_path_buf()];
    while let Some(folder) = folders.pop() {
        for found in fs::read_dir(folder).unwrap() {
            let path = found.unwrap().path();
            let metadata = fs::symlink_metadata(&path).unwrap();
            let contents = if metadata.is_file() {
                fs::read(&path).unwrap()
            } else {
                Vec::new()
            };
            if metadata.is_dir() {
                folders.push(path.clone());
            }
            out.push((path, metadata.permissions().mode(), contents));
        }
    }
    out.sort();
    out
}

#[test]
fn unpacks_files_and_modes() {
    let test = Test::new();
    let long = format!("share/{}/{}", "d".repeat(120), "f".repeat(150));
    let builder = tar_builder(&tar_of(&[
        folder("./"),
        entry(b"./bin/", FOLDER, 0o000, b"", b""),
        entry(b"./bin/testapp", FILE, 0o4700, b"", b"run"),
        entry(b"bin/group", FILE, 0o010, b"", b"g"),
        entry(b"lib/so", FILE, 0o666, b"", b"so"),
        folder("empty"),
        long_name(long.as_bytes()),
        file("cut short", b"long"),
        pax("path", "share/p\u{e4}x".as_bytes()),
        file("also cut short", b"pax"),
        pax("mtime", b"1.5"),
        file("share/timed", b""),
    ]));
    test.unpack(&builder, &Limits::default())
        .expect("should unpack");

    let target = test.target();
    for (path, contents) in [
        (EXEC, &b"run"[..]),
        ("bin/group", b"g"),
        ("lib/so", b"so"),
        (&long, b"long"),
        ("share/p\u{e4}x", b"pax"),
        ("share/timed", b""),
    ] {
        assert_eq!(fs::read(target.join(path)).unwrap(), contents, "{path}");
    }
    for (path, expected) in [
        (EXEC, 0o755),
        ("bin/group", 0o755),
        ("lib/so", 0o644),
        (&long, 0o644),
        ("", 0o755),
        ("bin", 0o755),
        ("lib", 0o755),
        ("share", 0o755),
        ("empty", 0o755),
    ] {
        assert_eq!(mode(&target.join(path)), expected, "{path}");
    }
    assert!(!target.join("cut short").exists());

    // The player runs with umask 077. The umask belongs to the whole process,
    // so this test runs itself again in another one.
    if std::env::var_os("UNPACK_UNDER_UMASK").is_none() {
        let out = Command::new("/bin/sh")
            .args(["-c", "umask 077 && exec \"$@\"", "sh"])
            .arg(std::env::current_exe().unwrap())
            .args(["--exact", "unpacks_files_and_modes"])
            .env("UNPACK_UNDER_UMASK", "1")
            .output()
            .unwrap();
        let text = String::from_utf8_lossy(&out.stdout);
        assert!(
            out.status.success() && text.contains("1 passed"),
            "under umask 077: {text}"
        );
    }
}

#[test]
fn dotdot_is_refused() {
    let test = Test::new();
    for name in ["../x", "a/../x", "a/..", "..", "./../x"] {
        let error = test.refused(&[exec(), file(name, b"x")]);
        assert!(matches!(error, UnpackError::BadName), "{name}: {error:?}");
    }
    let long = format!("{}/../x", "d".repeat(200));
    for (name, record) in [
        ("long name", long_name(long.as_bytes())),
        ("pax", pax("path", b"a/../x")),
    ] {
        let error = test.refused(&[exec(), record, file("harmless", b"x")]);
        assert!(matches!(error, UnpackError::BadName), "{name}: {error:?}");
    }
}

#[test]
fn a_name_that_is_not_plain_is_refused() {
    let test = Test::new();
    for name in [&b""[..], b"a//b", b"a/./b", b"a/.", b".", b"a/", b"a\xff"] {
        let error = test.refused(&[exec(), entry(name, FILE, 0o644, b"", b"x")]);
        assert!(matches!(error, UnpackError::BadName), "{name:?}: {error:?}");
    }
    for (name, record) in [
        ("long name with NUL", long_name(b"a\0b")),
        ("pax with NUL", pax("path", b"a\0b")),
        ("empty long name", long_name(b"")),
    ] {
        let error = test.refused(&[exec(), record, file("harmless", b"x")]);
        assert!(matches!(error, UnpackError::BadName), "{name}: {error:?}");
    }
}

#[test]
fn absolute_path_is_refused() {
    let test = Test::new();
    let outside = test.dir.join("outer/absolute");
    let name = outside.to_str().unwrap();
    for entries in [
        vec![exec(), long_name(name.as_bytes()), file("x", b"x")],
        vec![exec(), file("/absolute", b"x")],
        vec![exec(), folder("/")],
    ] {
        let error = test.refused(&entries);
        assert!(matches!(error, UnpackError::BadName), "{error:?}");
    }
    assert!(!outside.exists());
}

#[test]
fn symlink_is_refused() {
    let test = Test::new();
    let error = test.refused(&[exec(), entry(b"link", SYMLINK, 0o777, b"bin", b"")]);
    assert!(matches!(error, UnpackError::BadType(SYMLINK)), "{error:?}");
}

#[test]
fn hard_link_is_refused() {
    let test = Test::new();
    let error = test.refused(&[
        exec(),
        entry(b"link", HARD_LINK, 0o644, b"bin/testapp", b""),
    ]);
    assert!(
        matches!(error, UnpackError::BadType(HARD_LINK)),
        "{error:?}"
    );
}

#[test]
fn device_is_refused() {
    let test = Test::new();
    // A character device, a block device and a pipe.
    for kind in *b"346" {
        let error = test.refused(&[exec(), entry(b"dev", kind, 0o644, b"", b"")]);
        assert!(
            matches!(error, UnpackError::BadType(k) if k == kind),
            "{error:?}"
        );
    }
}

#[test]
fn other_entry_types_are_refused() {
    let test = Test::new();
    // Continuous, GNU sparse, GNU long link, global PAX, a folder dump and one
    // that means nothing.
    for kind in *b"7SKgDZ" {
        let error = test.refused(&[exec(), entry(b"odd", kind, 0o644, b"", b"")]);
        assert!(
            matches!(error, UnpackError::BadType(k) if k == kind),
            "{}: {error:?}",
            kind as char
        );
    }
}

#[test]
fn a_bad_record_is_refused() {
    let test = Test::new();
    let huge = vec![b'a'; 1 << 20];
    for (name, records) in [
        ("huge long name", vec![long_name(&huge)]),
        ("huge pax", vec![pax("comment", &huge)]),
        ("size", vec![pax("size", b"1")]),
        ("sparse", vec![pax("GNU.sparse.major", b"1")]),
        ("link path", vec![pax("linkpath", b"bin")]),
        (
            "not pax",
            vec![entry(b"pax", PAX, 0o644, b"", b"nonsense\n")],
        ),
        ("two names", vec![long_name(b"one"), long_name(b"two")]),
        ("both kinds", vec![long_name(b"one"), pax("path", b"two")]),
    ] {
        let mut entries = vec![exec()];
        entries.extend(records);
        entries.push(file("harmless", b"x"));
        let error = test.refused(&entries);
        assert!(matches!(error, UnpackError::BadRecord), "{name}: {error:?}");
    }
    let error = test.refused(&[exec(), long_name(b"nothing follows")]);
    assert!(matches!(error, UnpackError::BadRecord), "{error:?}");
}

#[test]
fn a_duplicate_or_a_file_as_a_folder_is_refused() {
    let test = Test::new();
    for entries in [
        vec![exec(), file("a", b"1"), file("a", b"2")],
        vec![exec(), file("a", b"1"), file("./a", b"2")],
        vec![exec(), folder("a"), folder("a/")],
        vec![exec(), folder("a"), file("a", b"1")],
        vec![exec(), file("a/b", b"1"), file("a", b"2")],
        vec![exec(), file("a", b"1"), folder("a")],
        vec![exec(), folder("."), folder("./")],
    ] {
        let error = test.refused(&entries);
        assert!(matches!(error, UnpackError::Duplicate), "{error:?}");
    }
    for name in ["a/b", "a/b/c"] {
        let error = test.refused(&[exec(), file("a", b"1"), file(name, b"2")]);
        assert!(matches!(error, UnpackError::NotAFolder), "{error:?}");
    }
}

#[test]
fn too_many_entries_is_refused() {
    let test = Test::new();
    let limits = |entries| Limits {
        entries,
        ..Limits::default()
    };
    assert_eq!(Limits::default().entries, 10_000);
    // Two folders and two files, whether or not the folders have entries.
    let implied = good();
    let listed = tar_builder(&tar_of(&[
        folder("./"),
        folder("bin"),
        exec(),
        file("share/level", b"1"),
        folder("share"),
    ]));
    for builder in [implied, listed] {
        test.accepted(&builder, &limits(4));
        let error = test.refused_with(&builder, &limits(3));
        assert!(matches!(error, UnpackError::TooManyEntries), "{error:?}");
    }
    let folders = tar_builder(&tar_of(&[exec(), folder("a"), folder("b")]));
    test.accepted(&folders, &limits(4));
    let error = test.refused_with(&folders, &limits(3));
    assert!(matches!(error, UnpackError::TooManyEntries), "{error:?}");
}

#[test]
fn too_much_data_is_refused() {
    let test = Test::new();
    let limits = |bytes| Limits {
        bytes,
        ..Limits::default()
    };
    assert_eq!(Limits::default().bytes, 256 << 20);
    // "run" and ten bytes of a level: the total counts, not each file.
    test.accepted(&good(), &limits(13));
    let error = test.refused_with(&good(), &limits(12));
    assert!(matches!(error, UnpackError::TooMuchData), "{error:?}");

    // Much data in little archive, over several reads.
    let big = good().file("big", &vec![0; 1 << 20]);
    test.accepted(&big, &limits((1 << 20) + 13));
    let error = test.refused_with(&big, &limits((1 << 20) + 12));
    assert!(matches!(error, UnpackError::TooMuchData), "{error:?}");
}

#[test]
fn truncated_archive_is_refused() {
    let test = Test::new();
    let limits = Limits::default();
    let tar = tar_of(&[exec(), file("data", &[7; 2000])]);
    let gz = gzip(&tar);

    // The compressed stream is cut: in the middle, and in its own trailer.
    for len in [gz.len() / 2, gz.len() - 4] {
        let error = test.refused_with(&Builder::new().exec(EXEC).payload(&gz[..len]), &limits);
        assert!(
            matches!(&error, UnpackError::Archive(e) if e.kind() == ErrorKind::UnexpectedEof),
            "{len}: {error:?}"
        );
    }
    // The compressed stream is whole and the tar inside is cut: between two
    // entries, after the last one, and inside a file.
    for len in [1024, tar.len() - 1024, 1024 + 512 + 100] {
        let error = test.refused_with(&tar_builder(&tar[..len]), &limits);
        assert!(matches!(error, UnpackError::Truncated), "{len}: {error:?}");
    }
    // Inside a header.
    let error = test.refused_with(&tar_builder(&tar[..1100]), &limits);
    assert!(matches!(error, UnpackError::Archive(_)), "{error:?}");
}

#[test]
fn a_payload_that_is_no_archive_is_refused() {
    let test = Test::new();
    let limits = Limits::default();
    let mut bad_checksum = tar_of(&[exec()]);
    bad_checksum[0] = b'c';
    let mut long_tail = tar_of(&[exec()]);
    long_tail.resize(4 << 20, 0);
    for builder in [
        Builder::new().exec(EXEC).payload(b"not gzip at all"),
        tar_builder(&bad_checksum),
        // Padding after the end of the archive, without end.
        tar_builder(&long_tail),
    ] {
        let error = test.refused_with(&builder, &limits);
        assert!(matches!(error, UnpackError::Archive(_)), "{error:?}");
    }
    // The padding that `tar` writes is fine.
    let mut padded = tar_of(&[exec()]);
    padded.resize(20 * 512, 0);
    test.accepted(&tar_builder(&padded), &limits);
}

#[test]
fn payload_changed_after_the_check_is_refused() {
    let test = Test::new();
    let (path, bundle) = test.open(&good());
    // A byte of the time in the gzip header: the archive unpacks as before, so
    // only the hash can tell.
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.write_all_at(&[0x55], PAYLOAD + 4).unwrap();

    let error = unpack(&bundle, &test.target(), &Limits::default()).unwrap_err();
    assert!(matches!(error, UnpackError::WrongHash), "{error:?}");
    assert!(!test.target().exists());
}

#[test]
fn bytes_after_the_archive_are_hashed_too() {
    let test = Test::new();
    // Far more than the unpacker reads ahead.
    let mut payload = gzip(&tar_of(&[exec()]));
    payload.resize(payload.len() + (1 << 20), 7);
    let builder = Builder::new().exec(EXEC).payload(&payload);
    test.accepted(&builder, &Limits::default());

    let (path, bundle) = test.open(&builder);
    let file = fs::OpenOptions::new().write(true).open(path).unwrap();
    file.write_all_at(&[8], PAYLOAD + payload.len() as u64 - 1)
        .unwrap();
    let error = unpack(&bundle, &test.target(), &Limits::default()).unwrap_err();
    assert!(matches!(error, UnpackError::WrongHash), "{error:?}");
    assert!(!test.target().exists());
}

#[test]
fn missing_exec_is_refused() {
    let test = Test::new();
    for entries in [
        vec![file("bin/other", b"x")],
        vec![folder(EXEC)],
        vec![file("bin", b"x")],
    ] {
        let error = test.refused(&entries);
        assert!(matches!(error, UnpackError::MissingExec), "{error:?}");
    }
}

#[test]
fn exec_without_execute_bit_is_refused() {
    let test = Test::new();
    let error = test.refused(&[file(EXEC, b"run")]);
    assert!(matches!(error, UnpackError::NotExecutable), "{error:?}");
}

#[test]
fn nothing_is_written_outside_the_target() {
    let test = Test::new();
    let outer = test.dir.join("outer");
    let absolute = outer.join("evil");
    let absolute = absolute.to_str().unwrap().as_bytes();
    let before = snapshot(&outer);

    for (name, entries) in [
        ("dotdot", vec![file("../evil", b"x")]),
        ("deeper", vec![file("a/../../evil", b"x")]),
        ("over", vec![file("../sentinel", b"x")]),
        ("absolute", vec![long_name(absolute), file("x", b"x")]),
        ("pax", vec![pax("path", b"../evil"), file("x", b"x")]),
        (
            "through a link",
            vec![
                entry(b"link", SYMLINK, 0o777, b"..", b""),
                file("link/evil", b"x"),
            ],
        ),
        (
            "hard link",
            vec![
                entry(b"link", HARD_LINK, 0o644, b"../sentinel", b""),
                file("link", b"x"),
            ],
        ),
        ("folder", vec![folder("../evil")]),
    ] {
        let mut all = vec![exec()];
        all.extend(entries);
        test.refused(&all);
        assert_eq!(snapshot(&outer), before, "{name}");
    }
}

#[test]
fn a_target_that_exists_is_left_alone() {
    let test = Test::new();
    let (_, bundle) = test.open(&good());
    let target = test.target();
    let refused = |what: &str| {
        let before = snapshot(&test.dir.join("outer"));
        let error = unpack(&bundle, &target, &Limits::default()).unwrap_err();
        assert!(matches!(error, UnpackError::Exists), "{what}: {error:?}");
        assert_eq!(snapshot(&test.dir.join("outer")), before, "{what}");
    };

    fs::write(&target, b"mine").unwrap();
    refused("a file");
    fs::remove_file(&target).unwrap();
    fs::create_dir(&target).unwrap();
    refused("an empty folder");
    fs::remove_dir(&target).unwrap();
    std::os::unix::fs::symlink("nowhere", &target).unwrap();
    refused("a link");
}

#[test]
fn openssl_failing_while_unpacking_is_an_error() {
    let test = Test::new();
    // Large enough not to fit in a pipe.
    let mut payload = gzip(&tar_of(&[exec()]));
    payload.resize(1 << 20, 0);
    let path = test.dir.join("test.run");
    Builder::new()
        .exec(EXEC)
        .payload(&payload)
        .write(&test.key, &path)
        .unwrap();
    // Good enough for the check, then gone wrong.
    let marker = test.dir.join("checked");
    let openssl = test.program(
        "openssl",
        &format!(
            "if [ \"$1\" = dgst ]; then [ -e '{0}' ] && exit 1; : >'{0}'; fi\n\
             exec /usr/bin/openssl \"$@\"",
            marker.display()
        ),
    );
    let bundle = Bundle::open_with(&path, test.key.public(), &openssl).unwrap();
    let error = unpack(&bundle, &test.target(), &Limits::default()).unwrap_err();
    assert!(matches!(error, UnpackError::Openssl(_)), "{error:?}");
    assert!(!test.target().exists());
}

#[test]
fn openssl_is_collected_when_unpacking_stops_early() {
    let test = Test::new();
    let mut payload = gzip(&tar_of(&[file("../x", b"x")]));
    payload.resize(1 << 20, 0);
    let path = test.dir.join("test.run");
    Builder::new()
        .exec(EXEC)
        .payload(&payload)
        .write(&test.key, &path)
        .unwrap();
    let pids = test.dir.join("pids");
    let openssl = test.program(
        "openssl",
        &format!(
            "[ \"$1\" = dgst ] && echo $$ >>'{}'\nexec /usr/bin/openssl \"$@\"",
            pids.display()
        ),
    );
    let bundle = Bundle::open_with(&path, test.key.public(), &openssl).unwrap();
    let error = unpack(&bundle, &test.target(), &Limits::default()).unwrap_err();
    assert!(matches!(error, UnpackError::BadName), "{error:?}");

    // One for the check and one for the unpacking, both ended and waited for.
    let pids = fs::read_to_string(pids).unwrap();
    assert_eq!(pids.lines().count(), 2, "{pids}");
    for pid in pids.lines() {
        assert!(
            !Path::new("/proc").join(pid).exists(),
            "{pid} is still there"
        );
    }
}
