use mogrix_apphost::documents::{list, open, Entry};
use mogrix_apphost::manifest::Opens;
use mogrix_apphost::sys;
use std::ffi::{CString, OsStr};
use std::fs::{self, File, Permissions};
use std::io::Read;
use std::os::fd::{AsFd, AsRawFd};
use std::os::unix::ffi::OsStrExt;
use std::os::unix::fs::{symlink, PermissionsExt};
use std::os::unix::net::UnixListener;
use std::path::{Path, PathBuf};
use std::sync::atomic::{AtomicUsize, Ordering};
use std::time::{Duration, UNIX_EPOCH};

/// Two storage folders, removed when dropped.
struct Test {
    dir: PathBuf,
    storage: [PathBuf; 2],
}

impl Test {
    fn new() -> Test {
        static NEXT: AtomicUsize = AtomicUsize::new(0);
        let n = NEXT.fetch_add(1, Ordering::Relaxed);
        let dir = std::env::temp_dir().join(format!("documents-{}-{n}", std::process::id()));
        let storage = [dir.join("usb"), dir.join("card")];
        for folder in &storage {
            fs::create_dir_all(folder).unwrap();
        }
        Test { dir, storage }
    }

    /// Writes a file below the storage of this number.
    fn put(&self, storage: usize, path: &str) -> PathBuf {
        let path = self.storage[storage].join(path);
        fs::create_dir_all(path.parent().unwrap()).unwrap();
        fs::write(&path, "text").unwrap();
        path
    }

    fn list(&self) -> Vec<Entry> {
        list(&self.storage, &books())
    }

    fn names(&self) -> Vec<String> {
        self.list().into_iter().map(|entry| entry.name).collect()
    }
}

impl Drop for Test {
    fn drop(&mut self) {
        let _ = fs::remove_dir_all(&self.dir);
    }
}

fn books() -> Opens {
    Opens {
        folder: "Books".to_owned(),
        types: vec!["epub".to_owned(), "txt".to_owned()],
    }
}

fn make_fifo(path: &Path) {
    let name = CString::new(path.as_os_str().as_bytes()).unwrap();
    // SAFETY: the name ends in NUL.
    assert_eq!(unsafe { libc::mkfifo(name.as_ptr(), 0o600) }, 0);
}

#[test]
fn an_entry_says_all_about_its_file() {
    let test = Test::new();
    let path = test.put(1, "Books/One.EPUB");
    let modified = UNIX_EPOCH + Duration::new(1_700_000_000, 5000);
    let file = File::options().write(true).open(&path).unwrap();
    file.set_modified(modified).unwrap();
    // It is listed without being opened, which this would not allow.
    fs::set_permissions(&path, Permissions::from_mode(0o000)).unwrap();
    let expected = Entry {
        storage: test.storage[1].clone(),
        path,
        name: "One.EPUB".to_owned(),
        size: 4,
        modified,
    };
    assert_eq!(test.list(), [expected]);
}

#[test]
fn they_are_sorted_by_name_and_then_by_storage() {
    let test = Test::new();
    for name in ["b.txt", "C.txt", "\u{c9}.txt"] {
        test.put(0, &format!("Books/{name}"));
    }
    for name in ["a.txt", "B.TXT", "d.txt", "\u{e9}.epub"] {
        test.put(1, &format!("Books/{name}"));
    }
    let list = test.list();
    let found: Vec<_> = list
        .iter()
        .map(|entry| (entry.name.as_str(), entry.storage == test.storage[0]))
        .collect();
    assert_eq!(
        found,
        [
            ("a.txt", false),
            ("b.txt", true),
            ("B.TXT", false),
            ("C.txt", true),
            ("d.txt", false),
            ("\u{e9}.epub", false),
            ("\u{c9}.txt", true),
        ]
    );
}

#[test]
fn only_plain_files_of_the_types_are_listed() {
    let test = Test::new();
    let book = test.put(0, "Books/a book.txt");
    let folder = book.parent().unwrap();
    for other in [
        "Books/._a book.txt",
        "Books/.txt",
        "Books/a.pdf",
        "Books/txt",
        "Books/more/deep.txt",
        "Books/folder.txt/x",
        "top.txt",
        "Other/b.txt",
    ] {
        test.put(0, other);
    }
    symlink(&book, folder.join("link.txt")).unwrap();
    make_fifo(&folder.join("pipe.txt"));
    let _socket = UnixListener::bind(folder.join("socket.txt")).unwrap();
    fs::write(folder.join("line\n.txt"), "").unwrap();
    fs::write(folder.join(OsStr::from_bytes(b"\xff.txt")), "").unwrap();
    assert_eq!(test.names(), ["a book.txt"]);
}

#[test]
fn the_folder_is_found_in_any_case() {
    let test = Test::new();
    test.put(0, "books/a.txt");
    test.put(0, "BOOKS/b.txt");
    test.put(1, "bOOkS/c.txt");
    test.put(1, "Books2/d.txt");
    assert_eq!(test.names(), ["a.txt", "b.txt", "c.txt"]);
}

#[test]
fn a_folder_that_is_a_link_is_not_followed() {
    let test = Test::new();
    test.put(0, "Other/a.txt");
    symlink("Other", test.storage[0].join("Books")).unwrap();
    test.put(1, "Books/b.txt");
    assert_eq!(test.names(), ["b.txt"]);
}

#[test]
fn a_storage_that_cannot_be_read_is_passed_over() {
    let test = Test::new();
    test.put(1, "Books/a.txt");
    let file = test.dir.join("file");
    fs::write(&file, "").unwrap();
    let locked = test.dir.join("locked");
    fs::create_dir_all(locked.join("Books")).unwrap();
    fs::write(locked.join("Books/b.txt"), "").unwrap();
    let inner = test.dir.join("inner");
    fs::create_dir_all(inner.join("Books")).unwrap();
    for closed in [locked.clone(), inner.join("Books")] {
        fs::set_permissions(closed, Permissions::from_mode(0o000)).unwrap();
    }
    let storage = [
        test.dir.join("missing"),
        file,
        locked.clone(),
        inner.clone(),
        test.storage[1].clone(),
    ];
    let list = list(&storage, &books());
    for closed in [locked, inner.join("Books")] {
        fs::set_permissions(closed, Permissions::from_mode(0o700)).unwrap();
    }
    assert_eq!(list.len(), 1, "{list:?}");
    assert_eq!(list[0].name, "a.txt");
}

#[test]
fn the_first_1000_are_listed() {
    let test = Test::new();
    // The folders come first, and do not count.
    fs::create_dir_all(test.storage[0].join("Books/0.txt")).unwrap();
    for n in 0..600 {
        test.put(0, &format!("Books/{:04}.txt", 2 * n + 1));
        test.put(1, &format!("Books/{:04}.txt", 2 * n));
    }
    let expected: Vec<_> = (0..1000).map(|n| format!("{n:04}.txt")).collect();
    assert_eq!(test.names(), expected);
}

#[test]
fn one_is_opened_for_reading_alone() {
    let test = Test::new();
    test.put(0, "Books/a.txt");
    let mut file = open(&test.list()[0]).unwrap();
    assert_eq!(sys::access(file.as_fd()).unwrap(), Some(libc::O_RDONLY));
    // SAFETY: F_GETFD takes no pointer.
    let flags = unsafe { libc::fcntl(file.as_raw_fd(), libc::F_GETFD) };
    assert_eq!(flags, libc::FD_CLOEXEC);
    let mut text = String::new();
    file.read_to_string(&mut text).unwrap();
    assert_eq!(text, "text");
}

#[test]
fn what_took_the_place_of_a_document_is_not_opened() {
    let test = Test::new();
    let path = test.put(0, "Books/a.txt");
    let other = test.put(0, "Books/other");
    let entry = test.list().remove(0);
    fs::remove_file(&path).unwrap();
    assert!(open(&entry).is_err(), "nothing");
    symlink(other, &path).unwrap();
    assert!(open(&entry).is_err(), "a link");
    fs::remove_file(&path).unwrap();
    // This would wait for a writer.
    make_fifo(&path);
    assert!(open(&entry).is_err(), "a pipe");
    fs::remove_file(&path).unwrap();
    fs::create_dir(&path).unwrap();
    assert!(open(&entry).is_err(), "a folder");
}
