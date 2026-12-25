use mogrix_apphost::keyfile::hand_over;
use mogrix_apphost::spawn::User;
use std::ffi::CString;
use std::fs::{self, File, Permissions};
use std::io::{self, ErrorKind};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{symlink, MetadataExt, PermissionsExt};
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::sync::mpsc;
use std::thread;
use std::time::{Duration, SystemTime, UNIX_EPOCH};

const NAME: &str = "api-key";
const KEY: &[u8] = b"SECRET-0123456789\n";
const LIMIT: usize = 8 * 1024;

/// Two storage folders and an app's home, removed when dropped.
struct Test {
    dir: PathBuf,
    usb: PathBuf,
    card: PathBuf,
    home: PathBuf,
}

impl Test {
    fn new() -> Test {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("keyfile-{}-{n}", std::process::id()));
        let test = Test {
            usb: dir.join("usb"),
            card: dir.join("card"),
            home: dir.join("home"),
            dir,
        };
        for folder in [&test.usb, &test.card, &test.home] {
            fs::create_dir_all(folder).unwrap();
        }
        test
    }

    /// The key in the home.
    fn key(&self) -> PathBuf {
        self.home.join(NAME)
    }

    fn hand_over_as(&self, user: Option<User>) -> io::Result<bool> {
        let storage = [self.usb.clone(), self.card.clone()];
        hand_over(&storage, NAME, &self.home, user)
    }

    fn hand_over(&self) -> io::Result<bool> {
        self.hand_over_as(None)
    }

    /// The home has `contents` as its key, and nothing else.
    fn has_key(&self, contents: &[u8]) {
        assert_eq!(names(&self.home), [NAME]);
        let found = fs::symlink_metadata(self.key()).expect("a key");
        assert!(found.is_file(), "a regular file");
        assert_eq!(found.mode() & 0o7777, 0o600, "mode");
        assert_eq!(fs::read(self.key()).unwrap(), contents);
    }
}

impl Drop for Test {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn names(folder: &Path) -> Vec<String> {
    let mut names: Vec<String> = fs::read_dir(folder)
        .unwrap()
        .map(|entry| entry.unwrap().file_name().into_string().unwrap())
        .collect();
    names.sort();
    names
}

fn put(path: &Path, contents: &[u8], mode: u32) {
    fs::write(path, contents).unwrap();
    fs::set_permissions(path, Permissions::from_mode(mode)).unwrap();
}

fn at(seconds: u64, nanoseconds: u32) -> SystemTime {
    UNIX_EPOCH + Duration::new(seconds, nanoseconds)
}

fn set_time(path: &Path, time: SystemTime) {
    File::open(path).unwrap().set_modified(time).unwrap();
}

fn times(path: &Path) -> (i64, i64) {
    let found = fs::symlink_metadata(path).unwrap();
    (found.mtime(), found.mtime_nsec())
}

fn inode(path: &Path) -> u64 {
    fs::symlink_metadata(path).unwrap().ino()
}

fn make_pipe(path: &Path) {
    let path = CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: the path ends in NUL.
    assert_eq!(unsafe { libc::mkfifo(path.as_ptr(), 0o600) }, 0);
}

/// A group of this process that new files do not get, if there is one.
fn other_group() -> Option<u32> {
    let mut groups = [0; 256];
    // SAFETY: `groups` has room for as many as are asked for.
    let count = unsafe { libc::getgroups(256, groups.as_mut_ptr()) };
    // SAFETY: getegid only reads the process's own id.
    let own = unsafe { libc::getegid() };
    groups
        .into_iter()
        .take(usize::try_from(count).unwrap())
        .find(|&group| group != own)
}

fn own_user() -> User {
    // SAFETY: geteuid and getegid only read the process's own ids.
    let (uid, gid) = unsafe { (libc::geteuid(), libc::getegid()) };
    User { uid, gid }
}

#[test]
fn the_key_is_handed_over() {
    let test = Test::new();
    // What was copied over USB: the mode there is not the one in the home.
    put(&test.usb.join(NAME), KEY, 0o644);
    assert!(test.hand_over().unwrap());
    test.has_key(KEY);
    assert_eq!(fs::read(test.usb.join(NAME)).unwrap(), KEY, "the source");

    // For a user, whose file it then is.
    let Some(gid) = other_group() else {
        eprintln!("one group only: the owner is not checked");
        return;
    };
    let user = User { gid, ..own_user() };
    assert!(test.hand_over_as(Some(user)).unwrap(), "another owner");
    test.has_key(KEY);
    let found = fs::metadata(test.key()).unwrap();
    assert_eq!((found.uid(), found.gid()), (user.uid, user.gid));
    assert!(!test.hand_over_as(Some(user)).unwrap(), "the same owner");
}

#[test]
fn its_time_is_kept() {
    let test = Test::new();
    let source = test.card.join(NAME);
    put(&source, KEY, 0o600);
    set_time(&source, at(1_234_567_890, 123_456_789));
    assert!(test.hand_over().unwrap());
    test.has_key(KEY);
    assert_eq!(times(&test.key()), (1_234_567_890, 123_456_789));
}

#[test]
fn the_first_storage_wins() {
    let test = Test::new();
    put(&test.usb.join(NAME), b"from usb", 0o600);
    put(&test.card.join(NAME), b"from the card", 0o600);
    assert!(test.hand_over().unwrap());
    test.has_key(b"from usb");

    fs::remove_file(test.usb.join(NAME)).unwrap();
    assert!(test.hand_over().unwrap());
    test.has_key(b"from the card");

    // A storage folder that is not there, or is a file.
    let file = test.dir.join("file");
    put(&file, b"", 0o600);
    put(&test.usb.join(NAME), b"last", 0o600);
    let storage = [test.dir.join("none"), file, test.usb.clone()];
    assert!(hand_over(&storage, NAME, &test.home, None).unwrap());
    test.has_key(b"last");
}

#[test]
fn without_a_key_nothing_changes() {
    let test = Test::new();
    put(&test.usb.join("other"), KEY, 0o600);
    assert!(!test.hand_over().unwrap());
    assert_eq!(names(&test.home), [""; 0]);

    // What the home has stays, leftovers too.
    put(&test.key(), b"the app's own", 0o640);
    put(&test.home.join(".key-new"), b"left over", 0o600);
    assert!(!test.hand_over().unwrap());
    assert_eq!(names(&test.home), [".key-new", NAME]);
    assert_eq!(fs::read(test.key()).unwrap(), b"the app's own");
    assert_eq!(fs::metadata(test.key()).unwrap().mode() & 0o7777, 0o640);

    // Not even a home is needed.
    fs::remove_dir_all(&test.home).unwrap();
    assert!(!test.hand_over().unwrap());
    assert!(!test.home.exists());
}

#[test]
fn an_unchanged_key_is_not_written_again() {
    let test = Test::new();
    put(&test.usb.join(NAME), KEY, 0o600);
    assert!(test.hand_over().unwrap());
    test.has_key(KEY);
    let first = inode(&test.key());
    assert!(!test.hand_over().unwrap());
    assert!(!test.hand_over_as(Some(own_user())).unwrap());
    assert_eq!(inode(&test.key()), first);
    test.has_key(KEY);

    // A file that others may read is not left so.
    fs::set_permissions(test.key(), Permissions::from_mode(0o644)).unwrap();
    assert!(test.hand_over().unwrap(), "another mode");
    test.has_key(KEY);
}

#[test]
fn a_new_key_replaces_the_old() {
    let test = Test::new();
    let source = test.usb.join(NAME);
    put(&source, b"old key", 0o600);
    set_time(&source, at(1_000_000, 5));
    assert!(test.hand_over().unwrap());

    // Each of size, seconds and nanoseconds alone tells that it is new.
    for (contents, time) in [
        (&b"a longer key"[..], at(1_000_000, 5)),
        (b"a second key", at(1_000_001, 5)),
        (b"a third key!", at(1_000_001, 6)),
    ] {
        put(&source, contents, 0o600);
        set_time(&source, time);
        assert!(test.hand_over().unwrap(), "{time:?}");
        test.has_key(contents);
    }
}

#[test]
fn a_link_or_folder_or_pipe_is_no_key() {
    let real = |test: &Test| {
        let file = test.dir.join("elsewhere");
        put(&file, b"not to be read", 0o600);
        file
    };
    for kind in ["link", "folder", "pipe"] {
        let test = Test::new();
        let source = test.usb.join(NAME);
        match kind {
            "link" => symlink(real(&test), &source).unwrap(),
            "folder" => fs::create_dir(&source).unwrap(),
            _ => make_pipe(&source),
        }
        // In a thread, as opening a pipe can wait for ever.
        let (done, result) = mpsc::channel();
        let (storage, home) = ([test.usb.clone(), test.card.clone()], test.home.clone());
        thread::spawn(move || done.send(hand_over(&storage, NAME, &home, None)));
        let written = result
            .recv_timeout(Duration::from_secs(10))
            .expect(kind)
            .expect(kind);
        assert!(!written, "{kind}");
        assert_eq!(names(&test.home), [""; 0], "{kind}");

        // The next storage is tried.
        put(&test.card.join(NAME), KEY, 0o600);
        assert!(test.hand_over().expect(kind), "{kind}");
        test.has_key(KEY);
    }
}

#[test]
fn a_key_that_is_too_long_is_refused() {
    let test = Test::new();
    put(&test.usb.join(NAME), &[b'k'; LIMIT], 0o600);
    assert!(test.hand_over().unwrap());
    test.has_key(&[b'k'; LIMIT]);

    // The next storage is not asked, and the old key stays.
    put(&test.usb.join(NAME), &[b'l'; LIMIT + 1], 0o600);
    put(&test.card.join(NAME), KEY, 0o600);
    let error = test.hand_over().expect_err("too long");
    assert_eq!(error.kind(), ErrorKind::InvalidData);
    test.has_key(&[b'k'; LIMIT]);
}

#[test]
fn links_in_the_home_are_not_followed() {
    let test = Test::new();
    let source = test.usb.join(NAME);
    put(&source, KEY, 0o600);
    set_time(&source, at(1_000_000, 5));

    // It looks just like the key, but the link to it is replaced all the same.
    let victim = test.dir.join("victim");
    put(&victim, &[b'v'; KEY.len()], 0o600);
    set_time(&victim, at(1_000_000, 5));
    symlink(&victim, test.key()).unwrap();
    symlink(&victim, test.home.join(".key-new")).unwrap();
    assert!(test.hand_over().unwrap());
    test.has_key(KEY);
    assert_eq!(fs::read(&victim).unwrap(), [b'v'; KEY.len()]);

    // The home itself.
    let other = test.dir.join("other");
    fs::create_dir(&other).unwrap();
    fs::remove_dir_all(&test.home).unwrap();
    symlink(&other, &test.home).unwrap();
    test.hand_over().expect_err("the home is a link");
    assert_eq!(names(&other), [""; 0]);
}

#[test]
fn leftovers_are_no_hindrance() {
    let test = Test::new();
    put(&test.usb.join(NAME), KEY, 0o600);
    let temporary = test.home.join(".key-new");
    put(&temporary, b"half a key", 0o400);
    assert!(test.hand_over().unwrap());
    test.has_key(KEY);

    // A folder there is the app's doing, and is not removed with what it has.
    fs::remove_file(test.key()).unwrap();
    fs::create_dir(&temporary).unwrap();
    put(&temporary.join("kept"), b"", 0o600);
    test.hand_over()
        .expect_err("a folder for the temporary file");
    assert_eq!(names(&temporary), ["kept"]);
    assert_eq!(names(&test.home), [".key-new"]);

    // When the last step fails, nothing is left behind.
    fs::remove_dir_all(&temporary).unwrap();
    fs::create_dir(test.key()).unwrap();
    test.hand_over().expect_err("a folder for the key");
    assert_eq!(names(&test.home), [NAME]);
}

#[test]
fn errors_do_not_show_the_key() {
    let test = Test::new();
    let source = test.usb.join(NAME);
    let check = |what: &str| {
        let error = test.hand_over().expect_err(what);
        let shown = format!("{error} {error:?} {error:#?}");
        assert!(!shown.contains("SECRET"), "{what}");
        assert!(!shown.contains("83, 69, 67"), "{what}");
    };
    put(&source, &KEY.repeat(1000), 0o600);
    check("too long");

    put(&source, KEY, 0o600);
    fs::create_dir(test.home.join(".key-new")).unwrap();
    check("a folder for the temporary file");

    fs::remove_dir(test.home.join(".key-new")).unwrap();
    fs::create_dir(test.key()).unwrap();
    check("a folder for the key");

    fs::remove_dir_all(&test.home).unwrap();
    check("no home");
}
