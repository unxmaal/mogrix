#![cfg(feature = "testkit")]

use mogrix_apphost::bundle::{Bundle, BundleError};
use mogrix_apphost::inbox::{
    seen, waiting, waiting_with, Trust, Waiting, MAX_ENTRIES, MAX_WAITING, STORAGE,
};
use mogrix_apphost::testkit::{Builder, TestKey};
use std::ffi::OsStr;
use std::fs::{self, Permissions};
use std::io::ErrorKind;
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{symlink, FileExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::process::Command;
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::Duration;

const SIGNATURE: usize = 8192;
const MANIFEST: usize = 8256;
const PAYLOAD: usize = 16384;
const LIMIT: Duration = Duration::from_secs(20);

/// Two storage folders and a key, removed when dropped.
struct Test {
    dir: PathBuf,
    key: TestKey,
}

impl Test {
    fn new() -> Test {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("inbox-{}-{n}", std::process::id()));
        fs::create_dir_all(dir.join("internal/Apps")).unwrap();
        fs::create_dir_all(dir.join("sd/Apps")).unwrap();
        Test {
            dir,
            key: TestKey::new().unwrap(),
        }
    }

    fn internal(&self) -> PathBuf {
        self.dir.join("internal")
    }

    fn sd(&self) -> PathBuf {
        self.dir.join("sd")
    }

    fn apps(&self) -> PathBuf {
        self.internal().join("Apps")
    }

    fn put(&self, path: &str, bytes: &[u8]) -> PathBuf {
        let path = self.dir.join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, bytes).unwrap();
        path
    }

    /// A stand-in for `openssl`. Written by another process, so no thread here
    /// holds it open for writing when one forks.
    fn program(&self, name: &str, body: &str) -> PathBuf {
        let path = self.dir.join(name);
        let script = format!("#!/bin/sh\\n{body}\\n");
        assert!(Command::new("/bin/sh")
            .args([
                "-c",
                "printf \"$1\" >\"$2\" && chmod 700 \"$2\"",
                "sh",
                &script
            ])
            .arg(&path)
            .status()
            .unwrap()
            .success());
        path
    }

    fn good(&self, name: &str, version: &str) -> Vec<u8> {
        app(name, version).build(&self.key).unwrap()
    }

    fn waiting(&self) -> Vec<Waiting> {
        waiting(&[&self.internal(), &self.sd()], self.key.public())
    }
}

impl Drop for Test {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn app(name: &str, version: &str) -> Builder {
    Builder::new()
        .name(name)
        .version(version)
        .file("bin/testapp", b"run")
}

fn paths(found: &[Waiting]) -> Vec<&Path> {
    found.iter().map(|w| w.path.as_path()).collect()
}

fn mkfifo(path: &Path) {
    assert!(Command::new("mkfifo").arg(path).status().unwrap().success());
}

#[test]
fn finds_runs_in_the_apps_folder_of_each_storage() {
    let t = Test::new();
    let one = t.good("Alpha", "1.0.0");
    let first = t.put("internal/Apps/a.run", &one);
    let second = t.put("sd/Apps/b.run", &t.good("Beta", "2.0"));
    // FAT does not tell these names from `Apps` and `.run`.
    let third = t.put("internal/APPS/c.RUN", &t.good("Gamma", "1"));
    let fourth = t.put("sd/apps/d.Run", &t.good("delta", "1"));
    // Not directly in an `Apps` folder.
    t.put("internal/top.run", &one);
    t.put("internal/Apps/deeper/e.run", &one);
    t.put("internal/Music/Apps/f.run", &one);
    t.put("internal/Apps2/g.run", &one);

    let found = t.waiting();
    assert_eq!(paths(&found), [&first, &second, &fourth, &third]);
    let names: Vec<String> = found.iter().map(Waiting::name).collect();
    assert_eq!(names, ["Alpha", "Beta", "delta", "Gamma"]);
    assert_eq!(found[0].size, one.len() as u64);
    assert_eq!(found[0].file_name(), "a.run");
    let manifest = Bundle::open(&first, t.key.public())
        .unwrap()
        .manifest()
        .clone();
    assert_eq!(found[0].trust, Trust::Trusted(manifest));
}

#[test]
fn ordered_by_name_then_version_then_path() {
    let t = Test::new();
    let d = t.put("internal/Apps/1.run", &t.good("same", "2.0"));
    let c = t.put("sd/Apps/2.run", &t.good("Same", "1.0"));
    let b = t.put("internal/Apps/3.run", &t.good("Same", "1.0"));
    let a = t.put("sd/Apps/4.run", &t.good("earlier", "9"));
    assert_eq!(paths(&t.waiting()), [&a, &b, &c, &d]);
}

#[test]
fn ignores_other_and_hidden_files() {
    let t = Test::new();
    let bytes = t.good("Alpha", "1");
    let good = t.put("internal/Apps/good.run", &bytes);
    for name in [
        "notes.txt",
        "run",
        "xrun",
        "good.run.part",
        ".run",
        ".hidden.run",
        "._good.run",
    ] {
        t.put(&format!("internal/Apps/{name}"), &bytes);
    }
    fs::create_dir(t.apps().join("folder.run")).unwrap();
    symlink(&good, t.apps().join("link.run")).unwrap();
    symlink("/dev/zero", t.apps().join("zero.run")).unwrap();
    mkfifo(&t.apps().join("pipe.run"));
    // A link is not an `Apps` folder.
    fs::remove_dir(t.sd().join("Apps")).unwrap();
    t.put("elsewhere/x.run", &bytes);
    symlink(t.dir.join("elsewhere"), t.sd().join("Apps")).unwrap();

    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let found = t.waiting();
        let _ = tx.send((found, t));
    });
    let (found, _t) = rx.recv_timeout(LIMIT).expect("waiting() did not return");
    assert_eq!(paths(&found), [&good]);
}

#[test]
fn unfinished_copy_is_not_offered() {
    let t = Test::new();
    let bytes = t.good("Alpha", "1");
    let len = bytes.len();
    for (name, len) in [
        ("empty", 0),
        ("stub", SIGNATURE),
        ("signature", MANIFEST),
        ("header-less-one", PAYLOAD - 1),
        ("header", PAYLOAD),
        ("all-less-one", len - 1),
    ] {
        t.put(&format!("internal/Apps/{name}.run"), &bytes[..len]);
    }
    let mut longer = bytes.clone();
    longer.push(0);
    t.put("internal/Apps/longer.run", &longer);
    // Too short to be looked into, whatever is in it.
    t.put("internal/Apps/junk.run", &[7; 100]);
    assert_eq!(t.waiting(), []);

    let whole = t.put("internal/Apps/whole.run", &bytes);
    assert_eq!(paths(&t.waiting()), [&whole]);
}

#[test]
fn untrusted_file_is_shown_as_untrusted() {
    let t = Test::new();
    let other = TestKey::new().unwrap();
    let theirs = app("Trust Me", "6.6.6").build(&other).unwrap();
    t.put("internal/Apps/a-other-key.run", &theirs);
    // Cut short, it is still not ours, and nothing says how long it should be.
    t.put("internal/Apps/b-other-short.run", &theirs[..PAYLOAD]);
    let mut changed = t.good("Trust Me", "1");
    changed[MANIFEST] ^= 1;
    t.put("internal/Apps/c-changed.run", &changed);
    // Signed by us, but not something this player can install.
    let arch = app("Trust Me", "1").arch("armv7hf").build(&t.key).unwrap();
    t.put("internal/Apps/d-arch.run", &arch);
    let exec = app("Trust Me", "1").exec("../up").payload(b"abc");
    t.put("internal/Apps/e-manifest.run", &exec.build(&t.key).unwrap());
    t.put("internal/Apps/f-junk.run", &vec![b'x'; PAYLOAD]);

    let found = t.waiting();
    let names: Vec<String> = found.iter().map(Waiting::name).collect();
    assert_eq!(
        names,
        [
            "a-other-key.run",
            "b-other-short.run",
            "c-changed.run",
            "d-arch.run",
            "e-manifest.run",
            "f-junk.run"
        ]
    );
    for w in &found {
        let ours = ["d-arch.run", "e-manifest.run"].contains(&w.name().as_str());
        let trust = if ours { Trust::Unfit } else { Trust::Untrusted };
        assert_eq!(w.trust, trust, "{}", w.name());
        assert_eq!(w.size, fs::metadata(&w.path).unwrap().len(), "{}", w.name());
    }
}

#[test]
fn an_app_for_a_newer_system_is_told_apart() {
    let t = Test::new();
    let near = serde_json::json!(["wifi", "later"]);
    let opens = serde_json::json!({"folder": "Books", "types": ["txt"], "later": 1});
    for (n, (name, value)) in [
        ("later", true.into()),
        ("schema", 2.into()),
        ("abi", 2.into()),
        ("reads", "later".into()),
        ("near", near),
        ("opens", opens),
    ]
    .into_iter()
    .enumerate()
    {
        let one = app("Trust Me", "1").field(name, value).build(&t.key);
        t.put(&format!("internal/Apps/{n}-{name}.run"), &one.unwrap());
    }
    let found = t.waiting();
    assert_eq!(found.len(), 6);
    for w in &found {
        assert_eq!(w.trust, Trust::Newer, "{}", w.name());
        assert!(w.name().ends_with(".run"), "nothing it says of itself");
    }
    // The same from someone else is only not ours.
    let other = TestKey::new().unwrap();
    let theirs = app("Trust Me", "1").field("later", true).build(&other);
    t.put("internal/Apps/0-later.run", &theirs.unwrap());
    assert_eq!(t.waiting()[0].trust, Trust::Untrusted);
}

#[test]
fn without_the_key_nothing_is_trusted() {
    let t = Test::new();
    t.put("internal/Apps/a.run", &t.good("Alpha", "1"));
    let found = waiting(&[&t.internal()], &t.dir.join("no-key"));
    assert_eq!(found.len(), 1);
    assert_eq!(found[0].trust, Trust::Unchecked);
    assert_eq!(found[0].name(), "a.run");
}

#[test]
fn file_names_are_safe_to_show() {
    let t = Test::new();
    for name in [
        &b"a\n\x1b[2J.run"[..],
        &b"b\xff\xfe.run"[..],
        "c\u{202e}nur.run".as_bytes(),
    ] {
        fs::write(t.apps().join(OsStr::from_bytes(name)), vec![0; PAYLOAD]).unwrap();
    }
    let found = t.waiting();
    let names: Vec<String> = found.iter().map(Waiting::name).collect();
    assert_eq!(
        names,
        [
            "a\u{fffd}\u{fffd}[2J.run",
            "b\u{fffd}\u{fffd}.run",
            "c\u{fffd}nur.run"
        ]
    );
    // The path is the real one, to install from.
    for w in &found {
        assert!(w.path.is_file(), "{:?}", w.path);
    }
}

#[test]
fn missing_storage_is_empty() {
    let t = Test::new();
    let nowhere = t.dir.join("nowhere");
    let key = t.key.public();
    assert_eq!(waiting(&[&nowhere], key), []);
    assert_eq!(waiting(&[], key), []);
    // Storage without an `Apps` folder, and with a file of that name.
    fs::remove_dir(t.apps()).unwrap();
    assert_eq!(t.waiting(), []);
    t.put("internal/Apps", b"not a folder");
    assert_eq!(t.waiting(), []);

    let found = t.put("sd/Apps/a.run", &t.good("Alpha", "1"));
    assert_eq!(paths(&waiting(&[&nowhere, &t.sd()], key)), [&found]);
}

/// Sets the mode back, so that the test can clean up.
struct Restore(PathBuf);

impl Drop for Restore {
    fn drop(&mut self) {
        let _ = fs::set_permissions(&self.0, Permissions::from_mode(0o755));
    }
}

#[test]
fn unreadable_things_do_not_hide_the_others() {
    let t = Test::new();
    let bytes = t.good("Alpha", "1");
    let good = t.put("sd/Apps/good.run", &bytes);
    let other = t.put("internal/apps/other.run", &bytes);
    let locked = t.put("sd/Apps/locked.run", &bytes);
    t.put("internal/Apps/in-locked.run", &bytes);
    let _a = Restore(locked.clone());
    let _b = Restore(t.apps());
    fs::set_permissions(&locked, Permissions::from_mode(0o000)).unwrap();
    fs::set_permissions(t.apps(), Permissions::from_mode(0o000)).unwrap();
    assert!(
        fs::read(&locked).is_err(),
        "the file must be unreadable here"
    );

    let found = t.waiting();
    assert_eq!(paths(&found), [&other, &good, &locked]);
    assert_eq!(found[2].trust, Trust::Unreadable);
}

/// Copied by root, say. Its owner has to be told, or looks for it in vain.
#[test]
fn a_file_that_may_not_be_read_is_told_apart() {
    let t = Test::new();
    let good = t.put("sd/Apps/good.run", &t.good("Alpha", "1"));
    let bytes = t.good("Trust Me", "6.6.6");
    let locked = t.put("sd/Apps/lo\u{202e}cked.run", &bytes);
    let _a = Restore(locked.clone());
    fs::set_permissions(&locked, Permissions::from_mode(0o000)).unwrap();
    assert_eq!(
        fs::read(&locked).unwrap_err().kind(),
        ErrorKind::PermissionDenied,
        "root reads everything: run this as another user"
    );
    let found = t.waiting();
    assert_eq!(paths(&found), [&good, &locked]);
    assert_eq!(found[1].trust, Trust::Unreadable);
    assert_eq!(found[1].name(), "lo\u{fffd}cked.run");
    assert_eq!(found[1].size, bytes.len() as u64);
    // Once it may be read, it is an app like any other.
    fs::set_permissions(&locked, Permissions::from_mode(0o644)).unwrap();
    assert!(matches!(t.waiting()[1].trust, Trust::Trusted(_)));

    // Only what is not allowed counts, not what went wrong or is gone.
    let told = |errno: i32| {
        let error = || BundleError::Io(std::io::Error::from_raw_os_error(errno));
        let found = waiting_with(&[&t.sd()], |_| Err(error()));
        found.into_iter().map(|w| w.trust).collect::<Vec<_>>()
    };
    for not_allowed in [libc::EPERM, libc::EACCES] {
        assert_eq!(told(not_allowed), [Trust::Unreadable, Trust::Unreadable]);
    }
    for other in [libc::EIO, libc::ENOENT] {
        assert_eq!(told(other), []);
    }
}

#[test]
fn stops_at_50_files() {
    let t = Test::new();
    let bytes = t.good("Alpha", "1");
    let mut expected = Vec::new();
    for n in (0..30).rev() {
        t.put(&format!("internal/Apps/{n:02}.run"), &bytes);
        t.put(&format!("sd/Apps/{n:02}.run"), &bytes);
    }
    // All of the first storage, then the first by file name of the second. A
    // file that is left out does not take a place.
    t.put("internal/Apps/00-short.run", b"");
    for n in 0..30 {
        expected.push(t.apps().join(format!("{n:02}.run")));
    }
    for n in 0..MAX_WAITING - 30 {
        expected.push(t.sd().join(format!("Apps/{n:02}.run")));
    }

    let found = t.waiting();
    assert_eq!(found.len(), 50);
    // One name and version, so they are in the order of their paths.
    assert_eq!(paths(&found), expected);
}

#[test]
fn looks_at_no_more_than_max_entries() {
    let t = Test::new();
    let one = t.put("one.run", &t.good("Alpha", "1"));
    let total = 3 * MAX_ENTRIES;
    for n in (0..total).rev() {
        fs::hard_link(&one, t.apps().join(format!("{n:05}.run"))).unwrap();
    }
    let found = t.waiting();
    assert_eq!(found.len(), MAX_WAITING);
    // Had every entry been read, these would be the first 50 by name. ext4
    // lists by hash, so a third of the entries does not hold all of those.
    let first: Vec<PathBuf> = (0..MAX_WAITING)
        .map(|n| t.apps().join(format!("{n:05}.run")))
        .collect();
    assert_ne!(paths(&found), first);
}

#[test]
fn header_does_not_read_the_payload() {
    let t = Test::new();
    let mut bytes = t.good("Alpha", "1");
    *bytes.last_mut().unwrap() ^= 1;
    let path = t.put("internal/Apps/changed.run", &bytes);
    let manifest = Bundle::header(&path, t.key.public()).expect("only the header is checked");
    assert_eq!(manifest.name, "Alpha");
    let error = Bundle::open(&path, t.key.public()).unwrap_err();
    assert!(matches!(error, BundleError::WrongHash), "{error:?}");
    assert_eq!(t.waiting()[0].trust, Trust::Trusted(manifest));

    // 64 GiB that are mostly a hole. Hashing them would take minutes.
    let size = 1 << 36;
    let run = app("Huge", "1").payload(b"").payload_size(size);
    let path = t.put("huge.run", &run.build(&t.key).unwrap());
    let file = fs::OpenOptions::new().write(true).open(&path).unwrap();
    file.write_all_at(b"x", PAYLOAD as u64 + size - 1).unwrap();
    let key = t.key.public().to_path_buf();
    let (tx, rx) = mpsc::channel();
    thread::spawn(move || {
        let _ = tx.send(Bundle::header(&path, &key).map(|m| m.payload_size));
    });
    let got = rx.recv_timeout(LIMIT).expect("header() read the payload");
    assert_eq!(got.unwrap(), size);
}

#[test]
fn a_signature_check_that_hangs_is_given_up() {
    let t = Test::new();
    let path = t.put("a.run", &t.good("Alpha", "1"));
    let openssl = t.program("openssl", "[ \"$1\" = pkeyutl ] && exec sleep 30\\nexit 1");
    let error = Bundle::open_with(&path, t.key.public(), &openssl).unwrap_err();
    assert!(
        matches!(&error, BundleError::Openssl(e) if e.kind() == ErrorKind::TimedOut),
        "{error:?}"
    );
}

/// The player shows `/media/internal/music` as "Internal Storage" over USB, so
/// that is where a user's `Apps` folder lands; the SD card is shown whole.
#[test]
fn looks_where_usb_copies_go() {
    assert_eq!(STORAGE, ["/media/internal/music", "/media/sd"]);
}

#[test]
fn a_check_that_fails_is_unchecked_not_untrusted() {
    let t = Test::new();
    let bytes = t.good("Trust Me", "6.6.6");
    t.put("internal/Apps/a.run", &bytes);
    let unchecked = |found: &[Waiting], what: &str| {
        assert_eq!(found.len(), 1, "{what}");
        assert_eq!(found[0].trust, Trust::Unchecked, "{what}");
        // Nothing that the file says of itself.
        assert_eq!(found[0].name(), "a.run", "{what}");
        assert_eq!(found[0].size, bytes.len() as u64, "{what}");
    };
    let with = |openssl: &Path| {
        waiting_with(&[&t.internal()], |path| {
            Bundle::open_with(path, t.key.public(), openssl).map(|b| b.manifest().clone())
        })
    };
    // The last takes as long as `openssl` is given.
    for (what, openssl) in [
        ("cannot start", t.dir.join("no-openssl")),
        ("killed", t.program("killed", "kill -9 $$")),
        ("too slow", t.program("slow", "exec sleep 30")),
    ] {
        unchecked(&with(&openssl), what);
    }
    unchecked(&waiting(&[&t.internal()], &t.dir.join("no-key")), "no key");

    // `openssl` did its job and said no.
    let found = with(&t.program("refuses", "exit 1"));
    assert_eq!(found[0].trust, Trust::Untrusted);
    let mut changed = bytes.clone();
    changed[SIGNATURE] ^= 1;
    t.put("internal/Apps/a.run", &changed);
    assert_eq!(t.waiting()[0].trust, Trust::Untrusted);
}

#[test]
fn what_is_seen_changes_only_with_the_files() {
    let t = Test::new();
    let (internal, sd) = (t.internal(), t.sd());
    let look = || seen(&[&internal, &sd]);
    assert_eq!(look(), []);
    let file = t.put("internal/Apps/a.run", b"one");
    let first = look();
    assert_eq!(first.len(), 1);
    assert_eq!(look(), first);
    // What `waiting` does not take is not seen either.
    t.put("internal/Apps/b.txt", b"two");
    t.put("internal/Apps/.c.run", b"two");
    assert_eq!(look(), first);
    // The same length.
    std::thread::sleep(Duration::from_millis(50)); // Longer than a tick of the file system.
    fs::write(&file, b"two").unwrap();
    let second = look();
    assert_ne!(second, first);
    t.put("sd/Apps/a.run", b"one");
    assert_eq!(look().len(), 2);
    fs::remove_dir_all(&sd).unwrap();
    assert_eq!(look(), second);
}
